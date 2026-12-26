use std::mem::MaybeUninit;

#[repr(align(64))]
struct Block {
    _bytes: [u8; 64],
}

/// Bytes with the alignment of a cache line.
#[derive(Default)]
pub struct AssetBuffer {
    /// Only the capacity is used.
    blocks: Vec<MaybeUninit<Block>>,
    size: usize,
}

impl AssetBuffer {
    pub fn zeroed(size: usize) -> Self {
        let mut buffer = Self::default();
        buffer.reserve(size);
        unsafe { buffer.blocks.as_mut_ptr().cast::<u8>().write_bytes(0, size) };
        buffer.size = size;
        buffer
    }

    /// Must only be called while the buffer is empty.
    pub(super) fn reserve(&mut self, size: usize) {
        self.blocks.reserve_exact(size.div_ceil(size_of::<Block>()));
    }

    /// Panics if the data is larger than the reserved memory.
    pub(super) fn extend(&mut self, data: &[u8]) {
        assert!(data.len() <= self.blocks.capacity() * size_of::<Block>() - self.size);
        unsafe {
            let target = self.blocks.as_mut_ptr().cast::<u8>().add(self.size);
            target.copy_from_nonoverlapping(data.as_ptr(), data.len());
        }
        self.size += data.len();
    }

    pub fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.blocks.as_ptr().cast(), self.size) }
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.blocks.as_mut_ptr().cast(), self.size) }
    }
}

impl From<&[u8]> for AssetBuffer {
    fn from(data: &[u8]) -> Self {
        let mut buffer = Self::default();
        buffer.reserve(data.len());
        buffer.extend(data);
        buffer
    }
}
