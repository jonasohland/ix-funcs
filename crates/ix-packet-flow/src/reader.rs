use std::{
    fs::{self, File},
    io,
    os::unix::fs::MetadataExt,
    path::Path,
    ptr::copy_nonoverlapping,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

use crate::{
    Config, Entry, Error, Notification, Result, SharedBytes,
    directory::{data_path, definition_path, flow_path, has_data},
    entry::Fragment,
    io_error,
    mapping::Mapping,
};

/// The result of `Reader::read`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    Entry(Entry),
    /// There is no new entry yet.
    Pending,
    /// The writer has overwritten the next entry. The reader continues at the newest keyframe, or after the last
    /// entry if there is no keyframe.
    Lost,
    /// All entries were read, and there will be no more. The flow has to be opened again.
    Closed,
}

struct Visit {
    read: Read,
    /// The number of slots that the entry uses.
    slot_count: u64,
}

enum EntryLocation {
    Flow { first_slot: u64, size: usize },
    Copy,
}

/// Reads a flow. The writer does not know its readers and does not wait for them.
pub struct Reader {
    mapping: Mapping,
    data: File,
    definition: String,
    /// The index of the next slot.
    next: u64,
    /// The data file was deleted, but the flow was not closed.
    is_deleted: bool,
    entry_location: EntryLocation,
    entry_copy: Vec<u8>,
}

impl Reader {
    /// Starts at the newest keyframe in the flow, or after the last entry if there is no keyframe.
    pub fn open(domain: impl AsRef<Path>, id: &str) -> Result<Self> {
        let directory = flow_path(domain.as_ref(), id)?;
        let error = |error: io::Error| match error.kind() {
            io::ErrorKind::NotFound => Error::NotFound(id.into()),
            _ => io_error(&directory)(error),
        };
        let data = File::open(data_path(&directory)).map_err(error)?;
        let definition = fs::read_to_string(definition_path(&directory)).map_err(error)?;
        // Otherwise the definition can be from a newer flow than the data.
        if !has_data(&directory, &data).map_err(error)? {
            return Err(Error::NotFound(id.into()));
        }
        let mapping = Mapping::open(&data, false).map_err(error)?.ok_or_else(|| Error::UnknownLayout(id.into()))?;
        let mut reader = Self {
            mapping,
            data,
            definition,
            next: 0,
            is_deleted: false,
            entry_location: EntryLocation::Copy,
            entry_copy: Vec::new(),
        };
        reader.seek();
        Ok(reader)
    }

    pub fn config(&self) -> Config {
        self.mapping.config()
    }

    /// The JSON text from the writer.
    pub fn definition(&self) -> &str {
        &self.definition
    }

    /// Whether the flow was closed or deleted. It has to be opened again to read from a new writer. A crash of
    /// the writer is only detected when another process removes or replaces the flow.
    pub fn is_closed(&self) -> bool {
        self.has_closed_flag() || self.data_is_deleted()
    }

    /// Copies the next entry into the buffer, and replaces its content. The buffer is empty if the result is not
    /// an entry. Does not block.
    pub fn read(&mut self, buffer: &mut Vec<u8>) -> Result<Read> {
        buffer.clear();
        let result = self.visit(|payload, size| {
            buffer.reserve(size);
            unsafe {
                copy_nonoverlapping(payload, buffer.as_mut_ptr().add(buffer.len()), size);
                buffer.set_len(buffer.len() + size);
            }
        });
        if !matches!(result, Ok(Visit { read: Read::Entry(_), .. })) {
            buffer.clear();
        }
        Ok(self.advance(result?))
    }

    /// Copies the next entry to the start of the buffer, and returns its size. The size is 0 if the result is not
    /// an entry. An entry that is larger than the buffer is skipped, and the error is `TooLarge`.
    pub fn read_to(&mut self, buffer: &mut [u8]) -> Result<(Read, usize)> {
        let mut size = 0;
        let visit = self.visit(|payload, fragment_size| {
            if let Some(target) = buffer.get_mut(size..size + fragment_size) {
                unsafe { copy_nonoverlapping(payload, target.as_mut_ptr(), fragment_size) };
            }
            size += fragment_size;
        })?;
        let read = self.advance(visit);
        if !matches!(read, Read::Entry(_)) {
            return Ok((read, 0));
        }
        if size > buffer.len() {
            return Err(Error::TooLarge { size, max: buffer.len() });
        }
        Ok((read, size))
    }

    /// Reads the next entry without a copy. `entry_data` then returns its data. If its fragments are not one after the
    /// other in memory, the entry is copied into a buffer of the reader.
    ///
    /// The writer can overwrite the entry at any time after this call.
    pub fn read_in_place(&mut self) -> Result<Read> {
        self.entry_copy.clear();
        self.entry_location = EntryLocation::Copy;
        let first_slot = self.next;
        let start = self.mapping.payload(first_slot).cast_const();
        let (mut size, mut is_contiguous) = (0, true);
        let visit = self.visit(|payload, fragment_size| {
            is_contiguous &= payload == start.wrapping_add(size);
            size += fragment_size;
        })?;
        if matches!(visit.read, Read::Entry(_)) {
            if !is_contiguous {
                let mut copy = std::mem::take(&mut self.entry_copy);
                let result = self.read(&mut copy);
                self.entry_copy = copy;
                return result;
            }
            self.entry_location = EntryLocation::Flow { first_slot, size };
        }
        Ok(self.advance(visit))
    }

    /// The data of the entry from the last call of `read_in_place`. It is empty if the result was not an entry.
    pub fn entry_data(&self) -> SharedBytes<'_> {
        match self.entry_location {
            EntryLocation::Flow { first_slot, size } => self.mapping.contiguous_slots(first_slot, size),
            EntryLocation::Copy => self.entry_copy.as_slice().into(),
        }
    }

    /// Returns the next entry without its data. The next call of `read` returns it again, or `Lost`.
    pub fn peek(&mut self) -> Result<Read> {
        Ok(self.visit(|_, _| ())?.read)
    }

    /// Continues after the next entry.
    pub fn skip(&mut self) -> Result<Read> {
        let visit = self.visit(|_, _| ())?;
        Ok(self.advance(visit))
    }

    fn advance(&mut self, Visit { read, slot_count }: Visit) -> Read {
        self.next += slot_count;
        read
    }

    /// Calls `copy` with the address and the size of each fragment of the next entry. The copied data is only
    /// correct if the result is an entry.
    fn visit(&mut self, copy: impl FnMut(*const u8, usize)) -> Result<Visit> {
        // Is read before the end, because there can be commits between the two.
        let is_closed = self.is_deleted || self.has_closed_flag();
        let end = self.end();
        if self.next >= end {
            let read = if is_closed { Read::Closed } else { Read::Pending };
            return Ok(Visit { read, slot_count: 0 });
        }
        let visited = self.visit_fragments(end, copy);
        if self.next < self.mapping.oldest_slot() {
            self.seek();
            return Ok(Visit { read: Read::Lost, slot_count: 0 });
        }
        let (entry, slot_count) = visited.ok_or(Error::Damaged(self.next))?;
        Ok(Visit { read: Read::Entry(entry), slot_count })
    }

    /// Waits until `read` has another result than `Pending`. Returns false after the timeout.
    pub fn wait(&mut self, timeout: Duration) -> Result<bool> {
        let start = Instant::now();
        loop {
            let notification = self.notification();
            if self.next < self.end() || self.is_deleted || self.has_closed_flag() {
                return Ok(true);
            }
            let Some(left) = timeout.checked_sub(start.elapsed()).filter(|left| !left.is_zero()) else {
                self.is_deleted = self.data_is_deleted();
                return Ok(self.is_deleted);
            };
            notification.wait(left).map_err(|error| Error::Io("futex".into(), error))?;
        }
    }

    /// For waiting for several events. It must be called before `read`, and the thread waits only if the result
    /// of `read` is `Pending`. After a timeout, `is_closed` detects a deleted flow.
    pub fn notification(&self) -> Notification {
        Notification::new(&self.mapping.state().counter)
    }

    fn end(&self) -> u64 {
        self.mapping.state().end.load(Ordering::Acquire)
    }

    fn has_closed_flag(&self) -> bool {
        self.mapping.state().closed.load(Ordering::Acquire) != 0
    }

    fn data_is_deleted(&self) -> bool {
        self.data.metadata().is_ok_and(|metadata| metadata.nlink() == 0)
    }

    fn seek(&mut self) {
        let end = self.end();
        let is_keyframe = |slot: &u64| {
            let fragment = Fragment::load(self.mapping.descriptor(*slot));
            fragment.is_first && fragment.entry.info.keyframe && fragment.entry.index == *slot
        };
        self.next = (self.mapping.oldest_slot()..end).rev().find(is_keyframe).unwrap_or(end);
    }

    /// Returns the next entry and the number of its slots, or `None` if its descriptors are not consistent. The
    /// writer can overwrite the entry at the same time, so the result is only correct if the slots are still
    /// there afterwards.
    fn visit_fragments(&self, end: u64, mut copy: impl FnMut(*const u8, usize)) -> Option<(Entry, u64)> {
        let config = self.config();
        let mut first = None;
        for position in 0..config.max_fragments() as u64 {
            let slot = self.next + position;
            if slot >= end {
                return None;
            }
            let fragment = Fragment::load(self.mapping.descriptor(slot));
            if fragment.entry.index != slot
                || fragment.is_first != (position == 0)
                || fragment.size > config.slot_size as usize
            {
                return None;
            }
            copy(self.mapping.payload(slot), fragment.size);
            let entry = *first.get_or_insert(fragment.entry);
            if fragment.is_last {
                return Some((entry, position + 1));
            }
        }
        None
    }
}
