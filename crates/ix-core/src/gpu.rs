//! GPU memory and streams.

use std::{
    ffi::c_void,
    path::Path,
    sync::{Arc, atomic::AtomicU32},
    thread::sleep,
    time::Duration,
};

pub use ix_processor::Stream;
use ix_processor::{Event, Registration, ffi};

use crate::{
    Grain, Result,
    layout::{Mapping, map_grains},
};

pub(crate) struct Memory(ix_processor::Memory);

impl Memory {
    pub fn new(gpu: i32, size: usize) -> Result<Self> {
        Ok(Self(ix_processor::Memory::new(gpu, ffi::IX_LOCATION_GPU, size)?))
    }

    /// Host memory that is registered with CUDA.
    pub fn registered(gpu: i32, size: usize) -> Result<Self> {
        Ok(Self(ix_processor::Memory::new(gpu, ffi::IX_LOCATION_HOST, size)?))
    }

    pub fn address(&self) -> *mut c_void {
        self.0.address()
    }
}

/// The GPU memory of an input, and the event after the last copy into it.
pub(crate) struct UploadTarget {
    memory: Memory,
    ready: Event,
}

impl UploadTarget {
    pub fn new(gpu: i32, size: usize) -> Result<Self> {
        Ok(Self { memory: Memory::new(gpu, size)?, ready: Event::new(gpu)? })
    }

    pub fn address(&self) -> *mut c_void {
        self.memory.address()
    }

    pub fn ready(&self) -> *mut c_void {
        self.ready.as_ptr().cast()
    }
}

/// The copies from the flows to the GPU. They have their own stream, so a processor can work with the first
/// inputs while the others are copied.
pub(crate) struct Uploads {
    stream: Stream,
    finished: Event,
}

impl Uploads {
    pub fn new(gpu: i32, wake: Arc<AtomicU32>) -> Result<Self> {
        Ok(Self { stream: Stream::new(gpu, wake)?, finished: Event::new(gpu)? })
    }

    /// # Safety
    /// The source must stay valid until the copy has finished.
    pub unsafe fn copy(&mut self, target: &UploadTarget, source: *const c_void, size: usize) -> Result<()> {
        unsafe { self.stream.copy(target.address(), source, size) }?;
        self.stream.record(&target.ready)?;
        Ok(())
    }

    /// Later work in `stream` starts after all copies.
    pub fn finish_before(&mut self, stream: &mut Stream) -> Result<()> {
        self.stream.record(&self.finished)?;
        stream.wait(&self.finished)?;
        Ok(())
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
