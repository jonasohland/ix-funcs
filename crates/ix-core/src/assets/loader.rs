use sha2::{Digest, Sha256};

use super::{
    AssetError,
    buffer::AssetBuffer,
    kind::{Load, Value},
};
use crate::Result;

/// Collects and checks the data of an asset. It does not need the instance, so another thread can use
/// it. The functions block.
pub struct AssetLoader {
    sha256: [u8; 32],
    size: usize,
    data: AssetBuffer,
    hash: Sha256,
    load: Load,
}

impl AssetLoader {
    pub(super) fn new(sha256: [u8; 32], size: usize, load: Load) -> Self {
        Self { sha256, size, data: AssetBuffer::default(), hash: Sha256::new(), load }
    }

    pub fn sha256(&self) -> [u8; 32] {
        self.sha256
    }

    pub fn size(&self) -> usize {
        self.size
    }

    /// Adds the next part of the data.
    pub fn write(&mut self, data: &[u8]) -> Result<(), AssetError> {
        if data.len() > self.size - self.data.bytes().len() {
            return Err(AssetError::Failed(format!("the data has more than {} bytes", self.size)));
        }
        if self.data.bytes().is_empty() {
            self.data.reserve(self.size);
        }
        self.hash.update(data);
        self.data.extend(data);
        Ok(())
    }

    /// Checks the complete data and converts it. This can take a long time.
    pub fn finish(self) -> Result<LoadedAsset, AssetError> {
        if self.data.bytes().len() != self.size {
            let reason = format!("the data has {} bytes instead of {}", self.data.bytes().len(), self.size);
            return Err(AssetError::Failed(reason));
        }
        if self.hash.finalize()[..] != self.sha256 {
            return Err(AssetError::Failed("the data has another SHA-256".into()));
        }
        (self.load)(self.data).map(LoadedAsset).map_err(AssetError::Rejected)
    }
}

/// An asset that no loop uses yet.
pub struct LoadedAsset(pub(super) Value);
