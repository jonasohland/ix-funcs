use std::{any::Any, marker::PhantomData, sync::Arc};

use ix_proto::{InvalidField, ToNative, unpack};
use prost::{Message, Name};

use super::{
    buffer::AssetBuffer,
    native::{NativeView, Raw},
};
use crate::{Error, Result, video::Location};

pub type Value = Box<dyn Any + Send>;
pub type Load = Box<dyn FnOnce(AssetBuffer) -> Result<Value, InvalidField> + Send>;
pub type Prepare = dyn Fn(Option<&prost_types::Any>, usize) -> Result<Load, InvalidField> + Send + Sync;

pub fn downcast<T: 'static>(value: &Value) -> &T {
    (**value).downcast_ref().expect("a slot has only assets of its type")
}

pub(crate) struct AssetKind<T> {
    /// Checks the description and the size, and returns the conversion of the data.
    pub(super) prepare: Box<Prepare>,
    /// Is empty if a processor in C++ cannot use the assets.
    pub(super) native: Option<NativeView>,
    value: PhantomData<fn() -> T>,
}

impl<T: Send + 'static> AssetKind<T> {
    fn new(
        prepare: impl Fn(Option<&prost_types::Any>, usize) -> Result<Load, InvalidField> + Send + Sync + 'static,
        native: Option<NativeView>,
    ) -> Self {
        Self { prepare: Box::new(prepare), native, value: PhantomData }
    }

    pub fn object(load: impl Fn(&[u8]) -> Result<T, InvalidField> + Send + Sync + 'static) -> Self {
        Self::without_info(move |data| load(data).map(Box::new), None)
    }

    pub fn message<M>(check: impl Fn(&T) -> Result<(), InvalidField> + Send + Sync + 'static) -> Self
    where
        M: Message + Default + ToNative<Native = T>,
    {
        let load = move |data: &[u8]| {
            let message = M::decode(data).map_err(|error| InvalidField::new("data", error.to_string()))?;
            let native = message.to_boxed_native()?;
            check(&native)?;
            Ok(native)
        };
        Self::without_info(load, Some(NativeView::object::<T>()))
    }

    fn without_info(
        load: impl Fn(&[u8]) -> Result<Box<T>, InvalidField> + Send + Sync + 'static,
        native: Option<NativeView>,
    ) -> Self {
        let load = Arc::new(load);
        let prepare = move |info: Option<&prost_types::Any>, _| {
            if info.is_some() {
                return Err(InvalidField::new("info", "the slot has no description"));
            }
            let load = load.clone();
            Ok(Box::new(move |data: AssetBuffer| Ok(load(data.bytes())? as Value)) as Load)
        };
        Self::new(prepare, native)
    }
}

impl<Info: Send + 'static> AssetKind<Raw<Info>> {
    pub fn raw<M>(
        location: Location,
        size: impl Fn(&Info) -> Result<u64, InvalidField> + Send + Sync + 'static,
    ) -> Result<Self>
    where
        M: Name + Default + ToNative<Native = Info>,
    {
        if location == Location::Gpu {
            return Err(Error::Unsupported("asset slots on the GPU are not implemented".into()));
        }
        let prepare = move |info: Option<&prost_types::Any>, actual: usize| {
            let (_, info) = unpack::<M>(info, "info")?;
            let expected = size(&info).map_err(|error| error.within("info"))?;
            if actual as u64 != expected {
                let reason = format!("{actual} bytes do not match the description, which needs {expected}");
                return Err(InvalidField::new("size", reason));
            }
            Ok(Box::new(move |data| Ok(Box::new(Raw::new(info, data)) as Value)) as Load)
        };
        Ok(Self::new(prepare, Some(NativeView::raw::<Info>(location))))
    }

    pub fn converted(load: impl Fn(&[u8]) -> Result<Raw<Info>, InvalidField> + Send + Sync + 'static) -> Self {
        Self { native: Some(NativeView::raw::<Info>(Location::Host)), ..Self::object(load) }
    }
}
