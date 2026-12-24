//! The protobuf messages that all media functions share, and the conversion of messages to C structs.

pub mod convert;

pub use convert::{InvalidField, ToNative};

pub mod v1 {
    include!(concat!(env!("OUT_DIR"), "/ix.v1.rs"));
}
