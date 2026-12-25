use std::{ffi::c_void, ptr::null_mut};

use crate::{Result, call, ffi};

/// GPU memory, or host memory that is registered with CUDA.
pub struct Memory {
    gpu: i32,
    location: ffi::ix_location,
    address: *mut c_void,
}

unsafe impl Send for Memory {}

impl Memory {
    pub fn new(gpu: i32, location: ffi::ix_location, size: usize) -> Result<Self> {
        let mut address = null_mut();
        call(|error| unsafe { ffi::ix_gpu_alloc(gpu, location, size, &mut address, error) })?;
        Ok(Self { gpu, location, address })
    }

    pub fn address(&self) -> *mut c_void {
        self.address
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        unsafe { ffi::ix_gpu_free(self.gpu, self.location, self.address) }
    }
}

/// The registration of existing host memory with CUDA.
pub struct Registration {
    gpu: i32,
    address: *mut c_void,
}

unsafe impl Send for Registration {}

impl Registration {
    /// # Safety
    /// The memory must stay mapped until the registration is dropped.
    pub unsafe fn new(gpu: i32, address: *mut c_void, size: usize) -> Result<Self> {
        call(|error| unsafe { ffi::ix_gpu_register(gpu, address, size, error) })?;
        Ok(Self { gpu, address })
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        unsafe { ffi::ix_gpu_unregister(self.gpu, self.address) }
    }
}
