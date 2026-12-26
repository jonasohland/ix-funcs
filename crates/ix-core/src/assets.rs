//! Assets, which are blocks of data that the control plane replaces as a whole.

mod buffer;
mod definition;
mod kind;
mod loader;
mod native;
mod slot;
#[cfg(test)]
mod tests;

use std::marker::PhantomData;

use ix_proto::InvalidField;

#[cfg(feature = "native")]
pub(crate) use self::native::RawAsset;
pub use self::{
    buffer::AssetBuffer,
    loader::{AssetLoader, LoadedAsset},
    native::Raw,
    slot::Assets,
};
pub(crate) use self::{
    definition::AssetDefinition,
    kind::AssetKind,
    slot::{AssetSender, assets},
};

/// Refers to an asset slot of the same `Setup`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssetId(pub(crate) usize);

/// Refers to an asset slot of the same `Setup`. `T` is the type of its assets.
#[derive(Debug)]
pub struct Asset<T> {
    id: AssetId,
    value: PhantomData<fn() -> T>,
}

impl<T> Clone for Asset<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Asset<T> {}

impl<T> Asset<T> {
    pub(crate) fn new(id: AssetId) -> Self {
        Self { id, value: PhantomData }
    }

    pub fn id(self) -> AssetId {
        self.id
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// The loop has no ticks while the slot is empty.
    Required,
    Optional,
}

/// Identifies the data of an asset and its description.
#[derive(Clone, Debug, PartialEq)]
pub struct AssetSpec {
    pub sha256: [u8; 32],
    pub size: u64,
    pub info: Option<prost_types::Any>,
}

/// Why an asset could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum AssetError {
    /// The data is not complete or not correct. Another transfer can succeed.
    #[error("{0}")]
    Failed(String),
    /// The function cannot use the data.
    #[error(transparent)]
    Rejected(InvalidField),
}
