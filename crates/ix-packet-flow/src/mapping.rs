use std::{
    fs::File,
    io,
    os::fd::AsRawFd,
    ptr::{NonNull, null_mut},
    sync::atomic::{Ordering, fence},
};

use crate::{
    SharedBytes,
    futex::wake_all,
    layout::{Config, Descriptor, Header, State},
};

/// A mapping of a complete data file with a known layout.
pub(crate) struct Mapping {
    memory: Memory,
    config: Config,
}

struct Memory {
    address: NonNull<u8>,
    size: usize,
}

unsafe impl Send for Memory {}

impl Memory {
    fn new(file: &File, size: u64, writable: bool) -> io::Result<Self> {
        let size = usize::try_from(size).map_err(io::Error::other)?;
        let protection = libc::PROT_READ | if writable { libc::PROT_WRITE } else { 0 };
        let address = unsafe { libc::mmap(null_mut(), size, protection, libc::MAP_SHARED, file.as_raw_fd(), 0) };
        if address == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { address: NonNull::new(address.cast()).expect("mmap returned an address"), size })
    }

    fn header(&self) -> &Header {
        unsafe { self.address.cast().as_ref() }
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.address.as_ptr().cast(), self.size) };
    }
}

impl Mapping {
    /// The file must be empty.
    pub fn create(file: &File, config: Config) -> io::Result<Self> {
        let size = config.file_size();
        // Without this, a write to a full tmpfs would end the process with SIGBUS.
        let status = unsafe { libc::posix_fallocate(file.as_raw_fd(), 0, size as libc::off_t) };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status));
        }
        let memory = Memory::new(file, size, true)?;
        unsafe { memory.address.cast::<Header>().as_mut() }.initialize(config);
        Ok(Self { memory, config })
    }

    /// Returns `None` if the layout is not known.
    pub fn open(file: &File, writable: bool) -> io::Result<Option<Self>> {
        let file_size = file.metadata()?.len();
        if file_size < size_of::<Header>() as u64 {
            return Ok(None);
        }
        let memory = Memory::new(file, file_size, writable)?;
        let config = memory.header().config(file_size);
        Ok(config.map(|config| Self { memory, config }))
    }

    pub fn config(&self) -> Config {
        self.config
    }

    pub fn state(&self) -> &State {
        &self.memory.header().state.0
    }

    pub fn descriptor(&self, slot: u64) -> &Descriptor {
        unsafe { self.memory.address.add(self.config.descriptor_offset(slot)).cast().as_ref() }
    }

    /// Other processes can read or change the payload at any time, so there is no reference to it.
    pub fn payload(&self, slot: u64) -> *mut u8 {
        unsafe { self.memory.address.add(self.config.slot_offset(slot)) }.as_ptr()
    }

    pub fn contiguous_slots(&self, first: u64, size: usize) -> SharedBytes<'_> {
        assert!(self.config.slot_offset(first) + size <= self.memory.size);
        unsafe { SharedBytes::from_mapped_memory(self.payload(first), size) }
    }

    /// Must be called before the writer changes a slot with an index below `end`. `end` must not decrease.
    pub fn reserve(&self, end: u64) {
        self.memory.header().reserved.0.store(end, Ordering::Relaxed);
        // A reader that sees a change of the slot also sees the reserved index.
        fence(Ordering::Release);
    }

    /// The first slot that the writer has not started to overwrite. If a slot was copied before this call and
    /// has at least this index, the copy is correct.
    pub fn oldest_slot(&self) -> u64 {
        fence(Ordering::Acquire);
        let reserved = self.memory.header().reserved.0.load(Ordering::Relaxed);
        reserved.saturating_sub(self.config.slot_count.into())
    }

    /// Makes all slots before `end` visible. The mapping must be writable.
    pub fn commit(&self, end: u64) {
        self.state().end.store(end, Ordering::Release);
        self.notify();
    }

    /// The mapping must be writable.
    pub fn close(&self) {
        self.state().closed.store(1, Ordering::Release);
        self.notify();
    }

    fn notify(&self) {
        let counter = &self.state().counter;
        counter.fetch_add(1, Ordering::Release);
        wake_all(counter);
    }
}
