use std::ffi::c_void;

use super::{
    buffer::AssetBuffer,
    kind::{Value, downcast},
};
use crate::{processor::AssetSlot, video::Location};

/// Data with a description, which a processor in C++ can use. `Info` is the C struct of the description.
pub struct Raw<Info> {
    pub info: Info,
    data: AssetBuffer,
}

impl<Info> Raw<Info> {
    pub fn new(info: Info, data: AssetBuffer) -> Self {
        Self { info, data }
    }

    /// The address is a multiple of 64.
    pub fn data(&self) -> &[u8] {
        self.data.bytes()
    }
}

/// An asset for the C API.
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub(crate) struct RawAsset {
    pub info: *const c_void,
    pub data: *const c_void,
    pub size: usize,
    pub version: u64,
}

fn address<T>(value: &T) -> *const c_void {
    std::ptr::from_ref(value).cast()
}

pub(super) struct NativeView {
    location: Location,
    info_size: usize,
    object_size: usize,
    #[cfg_attr(not(feature = "native"), allow(dead_code))]
    pub view: fn(&Value, u64) -> RawAsset,
}

impl NativeView {
    /// For assets of the type `Raw<Info>`.
    pub fn raw<Info: 'static>(location: Location) -> Self {
        let view = |value: &Value, version| {
            let raw = downcast::<Raw<Info>>(value);
            RawAsset { info: address(&raw.info), data: raw.data().as_ptr().cast(), size: raw.data().len(), version }
        };
        Self { location, info_size: size_of::<Info>(), object_size: 0, view }
    }

    pub fn object<T: 'static>() -> Self {
        let view = |value: &Value, version| RawAsset {
            info: std::ptr::null(),
            data: address(downcast::<T>(value)),
            size: size_of::<T>(),
            version,
        };
        Self { location: Location::Host, info_size: 0, object_size: size_of::<T>(), view }
    }

    pub fn slot(&self, name: &str) -> AssetSlot {
        AssetSlot {
            name: name.into(),
            location: self.location,
            info_size: self.info_size,
            object_size: self.object_size,
        }
    }
}
