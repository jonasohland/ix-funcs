//! Processors in C++.

use std::marker::PhantomData;

use ix_processor::{Processor as Handle, ffi};

use crate::{
    Error, Result, Validity,
    assets::RawAsset,
    audio::AudioBuffer,
    gpu::Stream,
    processor::{
        AssetSlot, DataBuffer, Info, InputState, InputStatus, Media, MediaKind, Processor, Slot, Slots, TableSlot,
    },
    tables::RawTable,
    video::{Frame, Location},
};

/// A processor that is implemented in C++. `Params` and `Values` are its C structs, or `()`.
pub struct Native<Params, Values> {
    handle: Handle,
    // Reused in each tick, so that no memory is allocated.
    frames: Vec<ffi::ix_video_frame>,
    /// The channels of all inputs, and then of all outputs.
    channels: Vec<*mut f32>,
    inputs: Vec<ffi::ix_input>,
    outputs: Vec<ffi::ix_output>,
    tables: Vec<ffi::ix_table>,
    assets: Vec<ffi::ix_asset>,
    types: PhantomData<fn(Params, Values)>,
}

// The pointers in the vectors are only used during `process`.
unsafe impl<Params, Values> Send for Native<Params, Values> {}

impl<Params, Values> Native<Params, Values> {
    /// # Safety
    /// See `ix_processor::Processor::new`.
    pub unsafe fn on_host<Config>(kind: &'static ffi::ix_processor_type, config: &Config) -> Result<Self> {
        // The processor does not use the number of the GPU.
        let native = unsafe { Self::new(kind, config, -1) }?;
        if native.uses_gpu() {
            return Err(Error::Setup("the processor has a slot on the GPU".into()));
        }
        Ok(native)
    }

    /// # Safety
    /// See `ix_processor::Processor::new`.
    pub unsafe fn new<Config>(kind: &'static ffi::ix_processor_type, config: &Config, gpu: i32) -> Result<Self> {
        let handle = unsafe { Handle::new::<Config, Params, Values>(kind, config, gpu) }?;
        let (inputs, outputs) = (handle.inputs().len(), handle.outputs().len());
        let (tables, assets) = (handle.tables().len(), handle.assets().len());
        Ok(Self {
            handle,
            frames: Vec::with_capacity(inputs),
            channels: Vec::new(),
            inputs: Vec::with_capacity(inputs),
            outputs: Vec::with_capacity(outputs),
            tables: Vec::with_capacity(tables),
            assets: Vec::with_capacity(assets),
            types: PhantomData,
        })
    }

    fn uses_gpu(&self) -> bool {
        let slots = self.handle.inputs().iter().chain(self.handle.outputs()).map(|slot| slot.location);
        slots.chain(self.handle.assets().iter().map(|slot| slot.location)).any(|slot| slot == ffi::IX_LOCATION_GPU)
    }
}

fn name(name: *const std::ffi::c_char) -> String {
    unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy().into_owned()
}

fn location(location: ffi::ix_location) -> Location {
    if location == ffi::IX_LOCATION_GPU { Location::Gpu } else { Location::Host }
}

fn slot(slot: &ffi::ix_slot) -> Slot {
    let media = match slot.media {
        ffi::IX_MEDIA_AUDIO => MediaKind::Audio,
        ffi::IX_MEDIA_DATA => MediaKind::Data,
        _ => MediaKind::Video,
    };
    Slot { name: name(slot.name), media, location: location(slot.location) }
}

fn table_slot(slot: &ffi::ix_table_slot) -> TableSlot {
    TableSlot { name: name(slot.name), row_size: slot.row_size }
}

fn asset_slot(slot: &ffi::ix_asset_slot) -> AssetSlot {
    AssetSlot {
        name: name(slot.name),
        location: location(slot.location),
        info_size: slot.info_size,
        object_size: slot.object_size,
    }
}

fn layout(frame: &Frame) -> ffi::ix_video_layout {
    let layout = frame.layout;
    ffi::ix_video_layout { pixel: layout.pixel, width: layout.width, height: layout.height, strides: layout.strides }
}

fn color(frame: &Frame) -> ffi::ix_video_color {
    let color = frame.color;
    ffi::ix_video_color { colorspace: color.colorspace, transfer: color.transfer, range: color.range }
}

fn video_frame(frame: &Frame) -> ffi::ix_video_frame {
    ffi::ix_video_frame {
        layout: layout(frame),
        planes: frame.planes.map(|plane| plane.cast_const().cast()),
        color: color(frame),
        ready: frame.ready.cast(),
    }
}

fn input(media: ffi::ix_media, status: &InputStatus) -> ffi::ix_input {
    let state = match status.state {
        InputState::Live => ffi::IX_INPUT_LIVE,
        InputState::Repeated => ffi::IX_INPUT_REPEATED,
        InputState::Replaced => ffi::IX_INPUT_REPLACED,
        InputState::Skipped => ffi::IX_INPUT_SKIPPED,
        InputState::Unconnected => ffi::IX_INPUT_UNCONNECTED,
    };
    ffi::ix_input { media, state, age_ns: status.age, ..Default::default() }
}

fn video_input(frame: &ffi::ix_video_frame, status: &InputStatus) -> ffi::ix_input {
    let mut input = input(ffi::IX_MEDIA_VIDEO, status);
    input.__bindgen_anon_1.video = ffi::ix_video_input { frames: frame, before: 0, after: 0, phase: status.phase };
    input
}

/// `channels` has the addresses of the channels of this block.
fn audio_input(block: &AudioBuffer, status: &InputStatus, channels: &[*mut f32]) -> ffi::ix_input {
    let mut input = input(ffi::IX_MEDIA_AUDIO, status);
    input.__bindgen_anon_1.audio = ffi::ix_audio_input {
        channels: channels.as_ptr().cast(),
        channel_count: channels.len() as u32,
        sample_count: block.block_size() as u32,
        before: 0,
        after: 0,
    };
    input
}

fn audio_output(block: &AudioBuffer, channels: &[*mut f32]) -> ffi::ix_output {
    let mut output = ffi::ix_output { media: ffi::IX_MEDIA_AUDIO, ..Default::default() };
    output.__bindgen_anon_1.audio = ffi::ix_audio_output {
        channels: channels.as_ptr(),
        channel_count: channels.len() as u32,
        sample_count: block.block_size() as u32,
    };
    output
}

fn video_output(frame: &Frame) -> ffi::ix_output {
    let mut output = ffi::ix_output { media: ffi::IX_MEDIA_VIDEO, ..Default::default() };
    output.__bindgen_anon_1.video = ffi::ix_video_output {
        layout: layout(frame),
        planes: frame.planes.map(|plane| plane.cast()),
        color: color(frame),
    };
    output
}

fn data_input(buffer: &DataBuffer, status: &InputStatus) -> ffi::ix_input {
    let mut input = input(ffi::IX_MEDIA_DATA, status);
    input.__bindgen_anon_1.data =
        ffi::ix_data_input { data: buffer.data, capacity: buffer.capacity, size: buffer.size };
    input
}

fn data_output(buffer: &DataBuffer) -> ffi::ix_output {
    let mut output = ffi::ix_output { media: ffi::IX_MEDIA_DATA, ..Default::default() };
    output.__bindgen_anon_1.data = ffi::ix_data_output { data: buffer.data, capacity: buffer.capacity, size: 0 };
    output
}

fn table(table: RawTable) -> ffi::ix_table {
    ffi::ix_table {
        rows: table.rows,
        row_count: table.row_count,
        changed: table.changed.map_or(std::ptr::null(), |changed| changed.as_ptr()),
        changed_count: table.changed.map_or(0, |changed| changed.len() as u32),
    }
}

fn asset(asset: RawAsset) -> ffi::ix_asset {
    ffi::ix_asset { info: asset.info, data: asset.data, size: asset.size, version: asset.version }
}

#[cfg(feature = "gpu")]
fn stream(stream: Option<&mut Stream>) -> *mut ffi::ix_stream {
    stream.map_or(std::ptr::null_mut(), |stream| stream.as_ptr())
}

#[cfg(not(feature = "gpu"))]
fn stream(_: Option<&mut Stream>) -> *mut ffi::ix_stream {
    std::ptr::null_mut()
}

fn refill<T>(values: &mut Vec<T>, new: impl Iterator<Item = T>) {
    values.clear();
    values.extend(new);
}

impl<Params, Values> Native<Params, Values> {
    fn fill_media(&mut self, inputs: &[Media], statuses: &[InputStatus], outputs: &mut [Media]) {
        // The addresses are written before pointers to them are used. The vectors only grow in the
        // first tick.
        self.frames.clear();
        self.channels.clear();
        for input in inputs {
            match input {
                Media::Video(frame) => self.frames.push(video_frame(frame)),
                // The C++ type of an input is const.
                Media::Audio(block) => {
                    self.channels.extend(block.channels().map(|channel| channel.as_ptr().cast_mut()));
                }
                Media::Data(_) => {}
            }
        }
        for output in outputs.iter_mut() {
            if let Media::Audio(block) = output {
                self.channels.extend(block.channels_mut().map(<[f32]>::as_mut_ptr));
            }
        }

        let (mut frames, mut channels) = (self.frames.iter(), &self.channels[..]);
        let mut take = |block: &AudioBuffer| {
            let (taken, rest) = channels.split_at(block.channel_count());
            channels = rest;
            taken
        };
        refill(
            &mut self.inputs,
            inputs.iter().zip(statuses).map(|(input, status)| match input {
                Media::Video(_) => video_input(frames.next().expect("there is a frame for each video input"), status),
                Media::Audio(block) => audio_input(block, status, take(block)),
                Media::Data(buffer) => data_input(buffer, status),
            }),
        );
        refill(
            &mut self.outputs,
            outputs.iter().map(|output| match output {
                Media::Video(frame) => video_output(frame),
                Media::Audio(block) => audio_output(block, take(block)),
                Media::Data(buffer) => data_output(buffer),
            }),
        );
    }
}

impl<Params, Values> Processor<Params, Values> for Native<Params, Values> {
    fn slots(&self) -> Option<Slots> {
        Some(Slots {
            inputs: self.handle.inputs().iter().map(slot).collect(),
            outputs: self.handle.outputs().iter().map(slot).collect(),
            tables: self.handle.tables().iter().map(table_slot).collect(),
            assets: self.handle.assets().iter().map(asset_slot).collect(),
        })
    }

    fn process(&mut self, info: Info<Params, Values>) -> Result<()> {
        // A loop has a stream if one of its slots is on the GPU, and `Setup` compares the slots. An asset
        // slot on the GPU does not exist yet.
        self.fill_media(info.inputs, info.input_statuses, info.outputs);
        refill(&mut self.tables, info.tables.raw().map(table));
        refill(&mut self.assets, info.assets.raw().map(asset));
        let native = ffi::ix_process_info {
            tick: ffi::ix_tick { index: info.tick.index, time: info.tick.time },
            params: std::ptr::from_ref(info.params).cast(),
            values: std::ptr::from_ref(info.values).cast(),
            inputs: self.inputs.as_ptr(),
            outputs: self.outputs.as_mut_ptr(),
            tables: self.tables.as_ptr(),
            tables_version: info.tables.version(),
            assets: self.assets.as_ptr(),
            stream: stream(info.stream),
        };
        unsafe { self.handle.process(&native) }?;
        for (output, media) in self.outputs.iter().zip(info.outputs) {
            if let Media::Data(buffer) = media {
                buffer.size = unsafe { output.__bindgen_anon_1.data.size };
            }
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<Validity> {
        match self.handle.finish() {
            Ok(()) => Ok(Validity::Valid),
            Err(ix_processor::Error::Native { status: ffi::IX_ERR_INVALID_INPUT, .. }) => Ok(Validity::Invalid),
            Err(error) => Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use ix_proto::v1::native::{IX_COLORSPACE_BT2100, IX_PIXEL_V210, IX_RANGE_FULL, IX_TRANSFER_HLG};

    use super::*;
    use crate::video::{VideoColor, VideoLayout};

    #[test]
    fn passes_the_color_of_inputs_and_outputs() {
        let layout = VideoLayout { pixel: IX_PIXEL_V210, width: 48, height: 1, strides: [128, 0] };
        let color = VideoColor { colorspace: IX_COLORSPACE_BT2100, transfer: IX_TRANSFER_HLG, range: IX_RANGE_FULL };
        let frame = Frame::new(layout, color, Location::Host, std::ptr::null_mut());
        let output = unsafe { video_output(&frame).__bindgen_anon_1.video };
        for native in [video_frame(&frame).color, output.color] {
            assert_eq!(
                (native.colorspace, native.transfer, native.range),
                (IX_COLORSPACE_BT2100, IX_TRANSFER_HLG, IX_RANGE_FULL)
            );
        }
    }
}
