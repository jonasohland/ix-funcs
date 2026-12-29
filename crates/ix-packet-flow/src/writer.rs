use std::{
    fs::{self, File},
    io,
    mem::zeroed,
    path::{Path, PathBuf},
    ptr::copy_nonoverlapping,
};

use crate::{
    Config, Entry, EntryInfo, Error, Result,
    directory::{
        Removal, Temporary, create_data, data_path, definition_path, flow_path, remove_if_unused, remove_locked,
    },
    entry::Fragment,
    io_error,
    mapping::Mapping,
};

/// Each attempt fails only if another process creates or removes the same flow at the same time.
const MAX_ATTEMPTS: usize = 10;

/// The only writer of a flow. Dropping it closes and removes the flow.
pub struct Writer {
    mapping: Mapping,
    /// Has the lock.
    data: File,
    domain: PathBuf,
    directory: PathBuf,
    /// The index after the last committed slot.
    end: u64,
    /// The index after the last slot that was changed, also by entries that were not committed.
    reserved: u64,
    /// The size of the open entry in bytes.
    size: usize,
}

impl Writer {
    /// Creates a flow. Replaces an existing one if its writer has crashed, and its readers then have to open the
    /// flow again. The definition is JSON text for the readers, which this library does not interpret.
    pub fn create(domain: impl AsRef<Path>, id: &str, definition: &str, config: Config) -> Result<Self> {
        let domain = domain.as_ref();
        let directory = flow_path(domain, id)?;
        if !config.is_valid() {
            return Err(Error::InvalidConfig(config));
        }

        let temporary = Temporary::create(domain)?;
        let path = data_path(temporary.path());
        let data = create_data(temporary.path()).map_err(io_error(&path))?;
        let mapping = Mapping::create(&data, config).map_err(io_error(&path))?;
        let path = definition_path(temporary.path());
        fs::write(&path, definition).map_err(io_error(&path))?;

        for _ in 0..MAX_ATTEMPTS {
            if temporary.publish(&directory)? {
                return Ok(Self { mapping, data, domain: domain.into(), directory, end: 0, reserved: 0, size: 0 });
            }
            if remove_if_unused(domain, &directory)? == Removal::InUse {
                return Err(Error::InUse(id.into()));
            }
        }
        Err(io_error(&directory)(io::ErrorKind::AlreadyExists.into()))
    }

    pub fn config(&self) -> Config {
        self.mapping.config()
    }

    /// The maximum size of an entry in bytes.
    pub fn max_entry_size(&self) -> usize {
        self.config().max_entry_size()
    }

    /// Writes a complete entry. Data that was added with `append` before is discarded.
    pub fn write(&mut self, data: &[u8], info: EntryInfo) -> Result<()> {
        self.discard();
        self.append(data)?;
        self.commit(info);
        Ok(())
    }

    /// Adds data to the end of the open entry, which readers do not see before `commit`. This overwrites the oldest
    /// slots, also if the entry is not committed. If the entry would be too large, nothing is added.
    pub fn append(&mut self, mut data: &[u8]) -> Result<()> {
        let (size, max) = (self.size + data.len(), self.max_entry_size());
        if size > max {
            return Err(Error::TooLarge { size, max });
        }
        let slot_size = self.config().slot_size as usize;
        while !data.is_empty() {
            let slot = self.end + (self.size / slot_size) as u64;
            let offset = self.size % slot_size;
            let (part, rest) = data.split_at(data.len().min(slot_size - offset));
            self.reserve(slot);
            unsafe { copy_nonoverlapping(part.as_ptr(), self.mapping.payload(slot).add(offset), part.len()) };
            self.size += part.len();
            data = rest;
        }
        Ok(())
    }

    /// The number of bytes that were added to the open entry.
    pub fn size(&self) -> usize {
        self.size
    }

    /// Removes all data from the open entry.
    pub fn discard(&mut self) {
        self.size = 0;
    }

    /// Makes the complete entry visible and wakes the readers. The next entry is empty.
    pub fn commit(&mut self, info: EntryInfo) {
        let size = std::mem::take(&mut self.size);
        let slot_size = self.config().slot_size as usize;
        // An empty entry also has a slot.
        let count = size.div_ceil(slot_size).max(1);
        let commit_time = tai_time();
        for position in 0..count {
            let index = self.end + position as u64;
            self.reserve(index);
            let fragment = Fragment {
                entry: Entry { index, commit_time, info },
                size: (size - position * slot_size).min(slot_size),
                is_first: position == 0,
                is_last: position + 1 == count,
            };
            fragment.store(self.mapping.descriptor(index));
        }
        self.end += count as u64;
        self.mapping.commit(self.end);
    }

    fn reserve(&mut self, slot: u64) {
        if slot >= self.reserved {
            self.reserved = slot + 1;
            self.mapping.reserve(self.reserved);
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.mapping.close();
        // If this fails, the flow has no lock after this, and the next writer or `remove_unused` removes it.
        let _ = remove_locked(&self.domain, &self.directory, &self.data);
    }
}

fn tai_time() -> u64 {
    let mut time: libc::timespec = unsafe { zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_TAI, &mut time) };
    time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64
}
