use std::{
    any::{Any, TypeId},
    sync::Arc,
};

use ix_proto::{InvalidField, ToNative, unpack};
use prost::{Message, Name};

use super::{AssetLoader, Need, buffer::AssetBuffer};
use crate::{Error, Result, processor::AssetSlot, video::Location};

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

pub type Value = Box<dyn Any + Send>;
pub type Load = Box<dyn FnOnce(AssetBuffer) -> Result<Value, InvalidField> + Send>;

type Prepare = dyn Fn(Option<&prost_types::Any>, usize) -> Result<Load, InvalidField> + Send + Sync;

/// An asset for the C API.
#[cfg_attr(not(feature = "gpu"), allow(dead_code))]
pub(crate) struct RawAsset {
    pub info: *const std::ffi::c_void,
    pub data: *const std::ffi::c_void,
    pub size: usize,
    pub version: u64,
}

fn address<T>(value: &T) -> *const std::ffi::c_void {
    std::ptr::from_ref(value).cast()
}

pub fn downcast<T: 'static>(value: &Value) -> &T {
    (**value).downcast_ref().expect("a slot has only assets of its type")
}

pub(crate) struct AssetDefinition {
    pub name: String,
    pub(super) value_type: TypeId,
    max_size: usize,
    pub need: Need,
    /// Checks the description and the size, and returns the conversion of the data.
    prepare: Box<Prepare>,
    /// Is empty if a processor in C++ cannot use the assets.
    pub(super) native: Option<Native>,
}

pub(super) struct Native {
    slot: AssetSlot,
    #[cfg_attr(not(feature = "gpu"), allow(dead_code))]
    pub view: fn(&Value, u64) -> RawAsset,
}

impl Native {
    /// For assets of the type `Raw<Info>`.
    fn raw<Info: 'static>(name: &str, location: Location) -> Self {
        let slot = AssetSlot { name: name.into(), location, info_size: size_of::<Info>(), object_size: 0 };
        let view = |value: &Value, version| {
            let raw = downcast::<Raw<Info>>(value);
            RawAsset { info: address(&raw.info), data: raw.data().as_ptr().cast(), size: raw.data().len(), version }
        };
        Self { slot, view }
    }
}

impl AssetDefinition {
    fn new<T: 'static>(
        name: &str,
        max_size: usize,
        need: Need,
        prepare: impl Fn(Option<&prost_types::Any>, usize) -> Result<Load, InvalidField> + Send + Sync + 'static,
        native: Option<Native>,
    ) -> Result<Self> {
        if max_size == 0 {
            return Err(Error::Setup(format!("the maximum size of the asset slot {name} is 0")));
        }
        Ok(Self {
            name: name.into(),
            value_type: TypeId::of::<T>(),
            max_size,
            need,
            prepare: Box::new(prepare),
            native,
        })
    }

    pub fn raw<M>(
        name: &str,
        location: Location,
        max_size: usize,
        need: Need,
        size: impl Fn(&M::Native) -> u64 + Send + Sync + 'static,
    ) -> Result<Self>
    where
        M: Name + Default + ToNative<Native: Send + 'static>,
    {
        if location == Location::Gpu {
            return Err(Error::Unsupported("asset slots on the GPU are not implemented".into()));
        }
        let prepare = move |info: Option<&prost_types::Any>, actual: usize| {
            let (_, info) = unpack::<M>(info, "info")?;
            let expected = size(&info);
            if actual as u64 != expected {
                let reason = format!("{actual} bytes do not match the description, which needs {expected}");
                return Err(InvalidField::new("size", reason));
            }
            Ok(Box::new(move |data| Ok(Box::new(Raw { info, data }) as Value)) as Load)
        };
        Self::new::<Raw<M::Native>>(name, max_size, need, prepare, Some(Native::raw::<M::Native>(name, location)))
    }

    pub fn converted<Info: Copy + Send + 'static>(
        name: &str,
        max_size: usize,
        need: Need,
        load: impl Fn(&[u8]) -> Result<Raw<Info>, InvalidField> + Send + Sync + 'static,
    ) -> Result<Self> {
        let native = Some(Native::raw::<Info>(name, Location::Host));
        Ok(Self { native, ..Self::object(name, max_size, need, load)? })
    }

    pub fn object<T: Send + 'static>(
        name: &str,
        max_size: usize,
        need: Need,
        load: impl Fn(&[u8]) -> Result<T, InvalidField> + Send + Sync + 'static,
    ) -> Result<Self> {
        Self::boxed(name, max_size, need, move |data| load(data).map(Box::new))
    }

    fn boxed<T: Send + 'static>(
        name: &str,
        max_size: usize,
        need: Need,
        load: impl Fn(&[u8]) -> Result<Box<T>, InvalidField> + Send + Sync + 'static,
    ) -> Result<Self> {
        let load = Arc::new(load);
        let prepare = move |info: Option<&prost_types::Any>, _| {
            if info.is_some() {
                return Err(InvalidField::new("info", "the slot has no description"));
            }
            let load = load.clone();
            Ok(Box::new(move |data: AssetBuffer| Ok(load(data.bytes())? as Value)) as Load)
        };
        Self::new::<T>(name, max_size, need, prepare, None)
    }

    pub fn message<M>(
        name: &str,
        max_size: usize,
        need: Need,
        check: impl Fn(&M::Native) -> Result<(), InvalidField> + Send + Sync + 'static,
    ) -> Result<Self>
    where
        M: Message + Default + ToNative<Native: Send + 'static>,
    {
        let load = move |data: &[u8]| {
            let message = M::decode(data).map_err(|error| InvalidField::new("data", error.to_string()))?;
            let native = message.to_boxed_native()?;
            check(&native)?;
            Ok(native)
        };
        let object_size = size_of::<M::Native>();
        let slot = AssetSlot { name: name.into(), location: Location::Host, info_size: 0, object_size };
        let view = |value: &Value, version| RawAsset {
            info: std::ptr::null(),
            data: address(downcast::<M::Native>(value)),
            size: size_of::<M::Native>(),
            version,
        };
        Ok(Self { native: Some(Native { slot, view }), ..Self::boxed(name, max_size, need, load)? })
    }

    /// Is empty if a processor in C++ cannot use the assets.
    pub fn slot(&self) -> Option<AssetSlot> {
        self.native.as_ref().map(|native| native.slot.clone())
    }

    /// The paths in an error start in the message of the asset.
    pub fn loader(
        &self,
        sha256: [u8; 32],
        size: u64,
        info: Option<&prost_types::Any>,
    ) -> Result<AssetLoader, InvalidField> {
        let size = usize::try_from(size).ok().filter(|size| *size <= self.max_size).ok_or_else(|| {
            InvalidField::new("size", format!("{size} is above the maximum {} of the slot", self.max_size))
        })?;
        if size == 0 {
            return Err(InvalidField::new("size", "is 0"));
        }
        let load = (self.prepare)(info, size)?;
        Ok(AssetLoader::new(sha256, size, load))
    }
}
