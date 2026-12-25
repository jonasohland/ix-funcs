use std::mem::MaybeUninit;

#[repr(align(64))]
struct Block {
    _bytes: [u8; 64],
}

/// Bytes with the alignment of a cache line.
#[derive(Default)]
pub struct Buffer {
    /// Only the capacity is used.
    blocks: Vec<MaybeUninit<Block>>,
    pub size: usize,
}

impl Buffer {
    pub fn reserve(&mut self, size: usize) {
        self.blocks.reserve_exact(size.div_ceil(size_of::<Block>()));
    }

    pub fn extend(&mut self, data: &[u8]) {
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
}
