//! Rust side of the C API for processors and the GPU helper.

pub use log::forward_to_tracing;

use std::{
    ffi::{CStr, c_void},
    mem::size_of,
    ptr::{NonNull, null_mut},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

mod log;

#[allow(non_camel_case_types, non_upper_case_globals, non_snake_case)]
pub mod ffi {
    include!(concat!(env!("OUT_DIR"), "/capi.rs"));
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{message} (status {status})")]
    Native { status: u32, message: String },
    #[error("processor {processor}: {what} has {native} bytes in C++ and {rust} in Rust")]
    Size { processor: String, what: &'static str, native: usize, rust: usize },
}

pub type Result<T> = std::result::Result<T, Error>;

fn call(function: impl FnOnce(*mut ffi::ix_error) -> ffi::ix_status) -> Result<()> {
    log::forward_to_tracing();
    let mut error = ffi::ix_error::default();
    let status = function(&mut error);
    if status == ffi::IX_OK {
        return Ok(());
    }
    let message = unsafe { CStr::from_ptr(error.message.as_ptr()) };
    Err(Error::Native { status, message: message.to_string_lossy().into_owned() })
}

/// A processor that is implemented in C++.
pub struct Processor {
    kind: &'static ffi::ix_processor_type,
    handle: NonNull<ffi::ix_processor>,
}

unsafe impl Send for Processor {}

impl Processor {
    /// `Config`, `Params` and `Values` are the C structs of the processor, or `()`.
    ///
    /// # Safety
    /// The functions in `kind` must follow the rules of the C API, and the structs must be
    /// the ones that the processor uses.
    pub unsafe fn new<Config, Params, Values>(
        kind: &'static ffi::ix_processor_type,
        config: &Config,
        gpu: i32,
    ) -> Result<Self> {
        for (what, native, rust) in [
            ("config", kind.config_size, size_of::<Config>()),
            ("params", kind.params_size, size_of::<Params>()),
            ("values", kind.values_size, size_of::<Values>()),
        ] {
            if native != rust {
                let processor = unsafe { CStr::from_ptr(kind.name) }.to_string_lossy().into_owned();
                return Err(Error::Size { processor, what, native, rust });
            }
        }
        let create = kind.create.expect("create is set");
        let mut handle = null_mut();
        call(|error| unsafe { create((config as *const Config).cast(), gpu, &mut handle, error) })?;
        Ok(Self { kind, handle: NonNull::new(handle).expect("create returned a processor") })
    }

    pub fn inputs(&self) -> &'static [ffi::ix_slot] {
        unsafe { std::slice::from_raw_parts(self.kind.inputs, self.kind.input_count) }
    }

    pub fn outputs(&self) -> &'static [ffi::ix_slot] {
        unsafe { std::slice::from_raw_parts(self.kind.outputs, self.kind.output_count) }
    }

    pub fn tables(&self) -> &'static [ffi::ix_table_slot] {
        // The pointer can be null if there are no tables.
        match self.kind.table_count {
            0 => &[],
            count => unsafe { std::slice::from_raw_parts(self.kind.tables, count) },
        }
    }

    pub fn assets(&self) -> &'static [ffi::ix_asset_slot] {
        match self.kind.asset_count {
            0 => &[],
            count => unsafe { std::slice::from_raw_parts(self.kind.assets, count) },
        }
    }

    /// # Safety
    /// All pointers in `info` must be valid as described in the C API. The media memory must
    /// stay valid until the work in the stream has finished.
    pub unsafe fn process(&mut self, info: &ffi::ix_process_info) -> Result<()> {
        let process = self.kind.process.expect("process is set");
        call(|error| unsafe { process(self.handle.as_ptr(), info, error) })
    }
}

impl Drop for Processor {
    fn drop(&mut self) {
        let destroy = self.kind.destroy.expect("destroy is set");
        unsafe { destroy(self.handle.as_ptr()) }
    }
}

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

/// A CUDA stream with a counter for finished work. Dropping it waits for the work.
pub struct Stream {
    handle: NonNull<ffi::ix_stream>,
    completion: NonNull<ffi::ix_completion>,
    signals: u32,
    _wake: Arc<AtomicU32>,
}

unsafe impl Send for Stream {}

impl Stream {
    /// `wake` is incremented after each signal, with a wake-up of the threads that wait for it.
    pub fn new(gpu: i32, wake: Arc<AtomicU32>) -> Result<Self> {
        let mut handle = null_mut();
        call(|error| unsafe { ffi::ix_stream_create(gpu, &mut handle, error) })?;
        let completion = Box::new(ffi::ix_completion { finished: 0, wake: wake.as_ptr() });
        Ok(Self {
            handle: NonNull::new(handle).expect("ix_stream_create returned a stream"),
            completion: NonNull::from(Box::leak(completion)),
            signals: 0,
            _wake: wake,
        })
    }

    pub fn as_ptr(&self) -> *mut ffi::ix_stream {
        self.handle.as_ptr()
    }

    /// # Safety
    /// Both memory ranges must stay valid until the work in the stream has finished.
    pub unsafe fn copy(&mut self, target: *mut c_void, source: *const c_void, size: usize) -> Result<()> {
        call(|error| unsafe { ffi::ix_stream_copy(self.handle.as_ptr(), target, source, size, error) })
    }

    /// Marks the end of the work that has been added so far.
    pub fn signal(&mut self) -> Result<()> {
        call(|error| unsafe { ffi::ix_stream_signal(self.handle.as_ptr(), self.completion.as_ptr(), error) })?;
        self.signals = self.signals.wrapping_add(1);
        Ok(())
    }

    /// Returns whether all signals have been reached, or the error of the stream.
    pub fn finished(&mut self) -> Result<bool> {
        let finished = unsafe { AtomicU32::from_ptr(&raw mut (*self.completion.as_ptr()).finished) };
        if finished.load(Ordering::Acquire) == self.signals {
            return Ok(true);
        }
        call(|error| unsafe { ffi::ix_stream_check(self.handle.as_ptr(), error) })?;
        Ok(false)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            ffi::ix_stream_destroy(self.handle.as_ptr());
            drop(Box::from_raw(self.completion.as_ptr()));
        }
    }
}
