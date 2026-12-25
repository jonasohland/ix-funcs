//! GPU memory and processors in C++.

mod native;

use std::{ffi::c_void, path::Path, thread::sleep, time::Duration};

pub use ix_processor::Stream;
use ix_processor::{Registration, ffi};

pub use self::native::Native;
use crate::{
    Grain, Result,
    layout::{Mapping, map_grains},
};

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
