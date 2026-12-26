use std::any::TypeId;

use ix_proto::InvalidField;

use super::{AssetKind, AssetLoader, AssetSpec, Need, kind::Prepare, native::NativeView};
use crate::{Error, Result, processor::AssetSlot};

pub(crate) struct AssetDefinition {
    pub name: String,
    max_size: usize,
    pub need: Need,
    pub(super) value_type: TypeId,
    prepare: Box<Prepare>,
    pub(super) native: Option<NativeView>,
}

impl AssetDefinition {
    pub fn new<T: 'static>(name: &str, max_size: usize, need: Need, kind: AssetKind<T>) -> Result<Self> {
        if max_size == 0 {
            return Err(Error::Setup(format!("the maximum size of the asset slot {name} is 0")));
        }
        Ok(Self {
            name: name.into(),
            max_size,
            need,
            value_type: TypeId::of::<T>(),
            prepare: kind.prepare,
            native: kind.native,
        })
    }

    /// Is empty if a processor in C++ cannot use the assets.
    pub fn slot(&self) -> Option<AssetSlot> {
        self.native.as_ref().map(|native| native.slot(&self.name))
    }

    /// The paths in an error start in the message of the asset.
    pub fn loader(&self, spec: &AssetSpec) -> Result<AssetLoader, InvalidField> {
        if spec.size == 0 {
            return Err(InvalidField::new("size", "is 0"));
        }
        if spec.size > self.max_size as u64 {
            let reason = format!("{} is above the maximum {} of the slot", spec.size, self.max_size);
            return Err(InvalidField::new("size", reason));
        }
        let size = spec.size as usize;
        let load = (self.prepare)(spec.info.as_ref(), size)?;
        Ok(AssetLoader::new(spec.sha256, size, load))
    }
}
