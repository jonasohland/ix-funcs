//! The content of the data file: a header, the descriptors of all slots, and the payloads of all slots.

use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64};

const MAGIC: u64 = u64::from_le_bytes(*b"ixpktflw");
const VERSION: u32 = 1;
const PAGE_SIZE: u64 = 4096;
const SLOT_ALIGNMENT: u32 = 64;

/// The size of the ring. It does not change while the flow exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// At least 2.
    pub slot_count: u32,
    /// The payload of a slot in bytes, a multiple of 64. A larger entry uses several slots.
    pub slot_size: u32,
}

impl Config {
    pub(crate) fn is_valid(&self) -> bool {
        self.slot_count >= 2
            && self.slot_size > 0
            && self.slot_size.is_multiple_of(SLOT_ALIGNMENT)
            && isize::try_from(self.file_size()).is_ok()
    }

    /// The writer can change this many slots before it commits them, and readers can use the others.
    pub(crate) fn max_fragments(&self) -> usize {
        self.slot_count as usize / 2
    }

    pub(crate) fn max_entry_size(&self) -> usize {
        self.max_fragments() * self.slot_size as usize
    }

    pub(crate) fn descriptor_offset(&self, slot: u64) -> usize {
        PAGE_SIZE as usize + self.position(slot) * size_of::<Descriptor>()
    }

    pub(crate) fn slot_offset(&self, slot: u64) -> usize {
        self.payload_offset() as usize + self.position(slot) * self.slot_size as usize
    }

    fn position(&self, slot: u64) -> usize {
        (slot % u64::from(self.slot_count)) as usize
    }

    fn payload_offset(&self) -> u64 {
        (PAGE_SIZE + u64::from(self.slot_count) * size_of::<Descriptor>() as u64).next_multiple_of(PAGE_SIZE)
    }

    pub(crate) fn file_size(&self) -> u64 {
        self.payload_offset().saturating_add(u64::from(self.slot_count) * u64::from(self.slot_size))
    }
}

/// A value in its own cache line.
#[repr(C, align(64))]
pub(crate) struct Aligned<T>(pub T);

#[repr(C)]
struct Constants {
    magic: u64,
    version: u32,
    slot_count: u32,
    slot_size: u32,
}

/// Is at the start of the file. Slot indexes start at 0 and are not reset at the end of the ring.
#[repr(C)]
pub(crate) struct Header {
    constants: Aligned<Constants>,
    pub state: Aligned<State>,
    /// The index after the last slot that the writer may have changed. It never decreases. The writer stores it
    /// before it changes a slot, and readers load it after they have copied one.
    pub reserved: Aligned<AtomicU64>,
}

#[repr(C)]
pub(crate) struct State {
    /// The index after the last committed slot.
    pub end: AtomicU64,
    /// The futex of the readers. Is incremented for each commit and when the flow is closed.
    pub counter: AtomicU32,
    /// Is 1 if there will be no more commits.
    pub closed: AtomicU32,
}

/// Describes the content of one slot.
#[repr(C, align(64))]
pub(crate) struct Descriptor {
    pub index: AtomicU64,
    pub size: AtomicU32,
    pub flags: AtomicU32,
    pub presentation_time: AtomicI64,
    pub decoding_time: AtomicI64,
    /// TAI time in nanoseconds.
    pub commit_time: AtomicU64,
}

const _: () = assert!(size_of::<Header>() == 192 && size_of::<Descriptor>() == 64);

impl Header {
    /// The atomic values are 0 in a new file.
    pub fn initialize(&mut self, config: Config) {
        let Config { slot_count, slot_size } = config;
        self.constants.0 = Constants { magic: MAGIC, version: VERSION, slot_count, slot_size };
    }

    /// Returns `None` if the layout is not known or does not fit into the file.
    pub fn config(&self, file_size: u64) -> Option<Config> {
        let Constants { magic, version, slot_count, slot_size } = self.constants.0;
        let config = Config { slot_count, slot_size };
        (magic == MAGIC && version == VERSION && config.is_valid() && config.file_size() <= file_size).then_some(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculates_the_size() {
        assert_eq!(Config { slot_count: 64, slot_size: 128 }.file_size(), 4096 + 4096 + 64 * 128);
        assert_eq!(Config { slot_count: 65, slot_size: 128 }.file_size(), 4096 + 8192 + 65 * 128);
    }

    #[test]
    fn checks_the_config() {
        let is_valid = |slot_count, slot_size| Config { slot_count, slot_size }.is_valid();
        assert!(is_valid(2, 64));
        assert!(!is_valid(1, 64));
        assert!(!is_valid(2, 0));
        assert!(!is_valid(2, 100));
        assert!(!is_valid(u32::MAX, u32::MAX - 63));
    }
}
