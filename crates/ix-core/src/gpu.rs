//! GPU memory and processors in C++.

use std::{ffi::c_void, marker::PhantomData, path::Path, thread::sleep, time::Duration};

use ix_processor::{Processor as Handle, Registration, ffi};

use crate::{
    Error, Grain, Result,
    layout::{Mapping, map_grains},
    processor::{AssetSlot, Info, Processor, Slot, Slots, TableSlot},
    video::{Frame, Location},
};

pub use ix_processor::Stream;

pub(crate) struct Memory(ix_processor::Memory);

impl Memory {
    pub fn new(gpu: i32, size: usize) -> Result<Self> {
        Ok(Self(ix_processor::Memory::new(gpu, ffi::IX_LOCATION_GPU, size)?))
    }

    pub fn address(&self) -> *mut c_void {
        self.0.address()
    }
}

/// The time between two registrations of memory. CUDA calls of a running loop wait for a registration
/// in the same process, and without a pause each call can wait for another one.
const REGISTRATION_PAUSE: Duration = Duration::from_millis(1);

/// A second mapping of the grains of a flow, which is registered with CUDA.
pub(crate) struct RegisteredGrains(Vec<(Registration, Mapping)>);

impl RegisteredGrains {
    pub fn new(gpu: i32, directory: &Path, count: usize, payload_size: usize) -> Result<Self> {
        map_grains(directory, count, payload_size)?
            .into_iter()
            .map(|mapping| {
                let registration = unsafe { Registration::new(gpu, mapping.address().cast(), mapping.size()) }?;
                sleep(REGISTRATION_PAUSE);
                Ok((registration, mapping))
            })
            .collect::<Result<_>>()
            .map(Self)
    }

    /// Drops the registrations with pauses, so that running loops are not delayed.
    pub fn release(self) {
        for grain in self.0 {
            drop(grain);
            sleep(REGISTRATION_PAUSE);
        }
    }

    pub fn payload(&self, grain: &Grain) -> *mut u8 {
        self.0[grain.slot].1.payload()
    }
}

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

fn layout(frame: &Frame) -> ffi::ix_video_layout {
    let layout = frame.layout;
    ffi::ix_video_layout { pixel: layout.pixel, width: layout.width, height: layout.height, strides: layout.strides }
}

impl<Params, Values> Processor<Params, Values> for Native<Params, Values> {
    fn slots(&self) -> Option<Slots> {
        Some(Slots {
            inputs: self.handle.inputs().iter().map(slot).collect(),
            outputs: self.handle.outputs().iter().map(slot).collect(),
            tables: self
                .handle
                .tables()
                .iter()
                .map(|table| TableSlot { name: name(table.name), row_size: table.row_size })
                .collect(),
            assets: self
                .handle
                .assets()
                .iter()
                .map(|asset| AssetSlot {
                    name: name(asset.name),
                    location: location(asset.location),
                    info_size: asset.info_size,
                    object_size: asset.object_size,
                })
                .collect(),
        })
    }

    fn process(&mut self, info: Info<Params, Values>) -> Result<()> {
        // The C++ side has a reference to the stream, so it cannot be null.
        let Some(stream) = info.stream else {
            return Err(Error::Unsupported("a C++ processor needs an input or output on the GPU".into()));
        };
        self.frames.clear();
        self.frames.extend(info.inputs.iter().map(|frame| ffi::ix_video_frame {
            layout: layout(frame),
            planes: frame.planes.map(|plane| plane.cast_const().cast()),
        }));
        self.inputs.clear();
        self.inputs.extend(self.frames.iter().map(|frame| {
            let mut input =
                ffi::ix_input { media: ffi::IX_MEDIA_VIDEO, state: ffi::IX_INPUT_LIVE, ..Default::default() };
            input.__bindgen_anon_1.video = ffi::ix_video_input { frames: frame, before: 0, after: 0, phase: 0.0 };
            input
        }));
        self.outputs.clear();
        self.outputs.extend(info.outputs.iter().map(|frame| {
            let mut output = ffi::ix_output { media: ffi::IX_MEDIA_VIDEO, ..Default::default() };
            output.__bindgen_anon_1.video =
                ffi::ix_video_output { layout: layout(frame), planes: frame.planes.map(|plane| plane.cast()) };
            output
        }));
        self.tables.clear();
        self.tables.extend(info.tables.raw().map(|table| ffi::ix_table {
            rows: table.rows,
            row_count: table.row_count,
            changed: table.changed.map_or(std::ptr::null(), |changed| changed.as_ptr()),
            changed_count: table.changed.map_or(0, |changed| changed.len() as u32),
        }));
        self.assets.clear();
        self.assets.extend(info.assets.raw().map(|asset| ffi::ix_asset {
            info: asset.info,
            data: asset.data,
            size: asset.size,
            version: asset.version,
        }));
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
