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
                return Ok(Self { mapping, data, domain: domain.into(), directory, end: 0, reserved: 0 });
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

    /// Starts an entry. This overwrites the oldest slots, also if the entry is not committed.
    pub fn begin(&mut self) -> EntryWriter<'_> {
        EntryWriter { writer: self, size: 0 }
    }

    /// Writes a complete entry.
    pub fn write(&mut self, data: &[u8], info: EntryInfo) -> Result<()> {
        let mut entry = self.begin();
        entry.append(data)?;
        entry.commit(info);
        Ok(())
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

/// An entry that readers do not see yet. Dropping it without `commit` discards it.
#[must_use]
pub struct EntryWriter<'a> {
    writer: &'a mut Writer,
    size: usize,
}

impl EntryWriter<'_> {
    /// Adds data to the end of the entry. If the entry would be too large, nothing is added.
    pub fn append(&mut self, mut data: &[u8]) -> Result<()> {
        let (size, max) = (self.size + data.len(), self.writer.max_entry_size());
        if size > max {
            return Err(Error::TooLarge { size, max });
        }
        let slot_size = self.writer.config().slot_size as usize;
        while !data.is_empty() {
            let slot = self.writer.end + (self.size / slot_size) as u64;
            let offset = self.size % slot_size;
            let (part, rest) = data.split_at(data.len().min(slot_size - offset));
            self.writer.reserve(slot);
            unsafe { copy_nonoverlapping(part.as_ptr(), self.writer.mapping.payload(slot).add(offset), part.len()) };
            self.size += part.len();
            data = rest;
        }
        Ok(())
    }

    /// Makes the complete entry visible and wakes the readers.
    pub fn commit(self, info: EntryInfo) {
        let Self { writer, size } = self;
        let slot_size = writer.config().slot_size as usize;
        // An empty entry also has a slot.
        let count = size.div_ceil(slot_size).max(1);
        let commit_time = tai_time();
        for position in 0..count {
            let index = writer.end + position as u64;
            writer.reserve(index);
            let fragment = Fragment {
                entry: Entry { index, commit_time, info },
                size: (size - position * slot_size).min(slot_size),
                is_first: position == 0,
                is_last: position + 1 == count,
            };
            fragment.store(writer.mapping.descriptor(index));
        }
        writer.end += count as u64;
        writer.mapping.commit(writer.end);
    }
}

fn tai_time() -> u64 {
    let mut time: libc::timespec = unsafe { zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_TAI, &mut time) };
    time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64
}
