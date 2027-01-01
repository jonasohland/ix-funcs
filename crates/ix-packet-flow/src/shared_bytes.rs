use std::{
    marker::PhantomData,
    ops::Range,
    ptr::{copy_nonoverlapping, slice_from_raw_parts},
};

/// Memory that another process can change, so it is not a reference.
#[derive(Clone, Copy)]
pub struct SharedBytes<'a> {
    bytes: *const [u8],
    memory: PhantomData<&'a [u8]>,
}

impl<'a> From<&'a [u8]> for SharedBytes<'a> {
    fn from(bytes: &'a [u8]) -> Self {
        Self { bytes, memory: PhantomData }
    }
}

impl SharedBytes<'_> {
    pub(crate) unsafe fn from_mapped_memory(start: *const u8, size: usize) -> Self {
        Self { bytes: slice_from_raw_parts(start, size), memory: PhantomData }
    }

    pub fn as_ptr(self) -> *const u8 {
        self.bytes.cast()
    }

    pub fn len(self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn slice(self, range: Range<usize>) -> Self {
        assert!(range.start <= range.end && range.end <= self.len());
        let start = self.as_ptr().wrapping_add(range.start);
        Self { bytes: slice_from_raw_parts(start, range.len()), memory: self.memory }
    }

    /// Copies as many bytes as the buffer can have, and returns them.
    pub fn copy_start(self, buffer: &mut [u8]) -> &[u8] {
        let size = self.len().min(buffer.len());
        unsafe { copy_nonoverlapping(self.as_ptr(), buffer.as_mut_ptr(), size) };
        &buffer[..size]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_a_part() {
        let part = SharedBytes::from([1, 2, 3, 4, 5].as_slice()).slice(1..4);
        assert_eq!(part.copy_start(&mut [0; 2]), [2, 3]);
        assert_eq!(part.copy_start(&mut [0; 9]), [2, 3, 4]);
        assert!(part.slice(3..3).is_empty());
    }

    #[test]
    #[should_panic]
    fn a_part_cannot_be_larger() {
        SharedBytes::from([1, 2, 3, 4, 5].as_slice()).slice(1..4).slice(0..4);
    }
}
