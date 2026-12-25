//! Rust side of the C API for processors and the GPU helper.

mod log;
mod memory;
mod processor;
mod stream;

use std::ffi::CStr;

pub use log::forward_to_tracing;
pub use memory::{Memory, Registration};
pub use processor::Processor;
pub use stream::Stream;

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
