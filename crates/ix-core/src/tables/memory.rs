use std::mem::MaybeUninit;

/// Memory for C structs of any type. The words can have padding of the structs, which is not
/// initialized.
#[derive(Clone)]
pub struct Memory(Vec<MaybeUninit<u64>>);

impl Memory {
    pub fn new(size: usize) -> Self {
        Self(vec![MaybeUninit::zeroed(); size.div_ceil(size_of::<u64>())])
    }

    /// Copies one struct. The offsets are in bytes.
    pub fn copy_from(&mut self, offset: usize, source: &Self, source_offset: usize, size: usize) {
        assert!(offset + size <= size_of_val(&*self.0) && source_offset + size <= size_of_val(&*source.0));
        unsafe {
            let target = self.0.as_mut_ptr().cast::<MaybeUninit<u8>>().add(offset);
            target.copy_from_nonoverlapping(source.0.as_ptr().cast::<MaybeUninit<u8>>().add(source_offset), size);
        }
    }

    pub fn write<T: Copy>(&mut self, offset: usize, value: T) {
        assert!(offset + size_of::<T>() <= size_of_val(&*self.0));
        unsafe { self.0.as_mut_ptr().byte_add(offset).cast::<T>().write_unaligned(value) };
    }

    pub fn as_ptr<T>(&self) -> *const T {
        self.0.as_ptr().cast()
    }
}
