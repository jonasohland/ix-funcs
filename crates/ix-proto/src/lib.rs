//! The protobuf messages that all media functions share, and the conversion of messages to C structs.

mod any;
pub mod convert;
mod error;

pub use any::{unpack, unpack_boxed};
pub use convert::{ToNative, text};
pub use error::InvalidField;

pub mod v1 {
    include!(concat!(env!("OUT_DIR"), "/ix.v1.rs"));
}
