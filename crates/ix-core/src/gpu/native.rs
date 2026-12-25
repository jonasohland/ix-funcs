use std::marker::PhantomData;

use ix_processor::{Processor as Handle, ffi};

use crate::{
    Error, Result,
    assets::RawAsset,
    processor::{AssetSlot, Info, Processor, Slot, Slots, TableSlot},
    tables::RawTable,
    video::{Frame, Location},
};

/// A processor that is implemented in C++. `Params` and `Values` are its C structs, or `()`.
pub struct Native<Params, Values> {
    handle: Handle,
    // Reused in each tick, so that no memory is allocated.
    frames: Vec<ffi::ix_video_frame>,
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
    pub unsafe fn new<Config>(kind: &'static ffi::ix_processor_type, config: &Config, gpu: i32) -> Result<Self> {
        let handle = unsafe { Handle::new::<Config, Params, Values>(kind, config, gpu) }?;
        let (inputs, outputs) = (handle.inputs().len(), handle.outputs().len());
        if handle.inputs().iter().chain(handle.outputs()).any(|slot| slot.media != ffi::IX_MEDIA_VIDEO) {
            return Err(Error::Unsupported("only video slots are implemented".into()));
        }
        let (tables, assets) = (handle.tables().len(), handle.assets().len());
        Ok(Self {
            handle,
            frames: Vec::with_capacity(inputs),
            inputs: Vec::with_capacity(inputs),
            outputs: Vec::with_capacity(outputs),
            tables: Vec::with_capacity(tables),
            assets: Vec::with_capacity(assets),
            types: PhantomData,
        })
    }
}

fn name(name: *const std::ffi::c_char) -> String {
    unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy().into_owned()
}

fn location(location: ffi::ix_location) -> Location {
    if location == ffi::IX_LOCATION_GPU { Location::Gpu } else { Location::Host }
}

fn slot(slot: &ffi::ix_slot) -> Slot {
    Slot { name: name(slot.name), location: location(slot.location) }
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

fn video_frame(frame: &Frame) -> ffi::ix_video_frame {
    ffi::ix_video_frame { layout: layout(frame), planes: frame.planes.map(|plane| plane.cast_const().cast()) }
}

fn input(frame: &ffi::ix_video_frame) -> ffi::ix_input {
    let mut input = ffi::ix_input { media: ffi::IX_MEDIA_VIDEO, state: ffi::IX_INPUT_LIVE, ..Default::default() };
    input.__bindgen_anon_1.video = ffi::ix_video_input { frames: frame, before: 0, after: 0, phase: 0.0 };
    input
}

fn output(frame: &Frame) -> ffi::ix_output {
    let mut output = ffi::ix_output { media: ffi::IX_MEDIA_VIDEO, ..Default::default() };
    output.__bindgen_anon_1.video =
        ffi::ix_video_output { layout: layout(frame), planes: frame.planes.map(|plane| plane.cast()) };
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

fn refill<T>(values: &mut Vec<T>, new: impl Iterator<Item = T>) {
    values.clear();
    values.extend(new);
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
        // The C++ side has a reference to the stream, so it cannot be null.
        let Some(stream) = info.stream else {
            return Err(Error::Unsupported("a C++ processor needs an input or output on the GPU".into()));
        };
        refill(&mut self.frames, info.inputs.iter().map(video_frame));
        refill(&mut self.inputs, self.frames.iter().map(input));
        refill(&mut self.outputs, info.outputs.iter().map(output));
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
            stream: stream.as_ptr(),
        };
        unsafe { self.handle.process(&native) }?;
        Ok(())
    }
}
