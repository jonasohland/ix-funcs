use ix_packet_flow::{EntryInfo, Writer};

use crate::Result;

#[derive(Default)]
pub(crate) struct EntryState {
    /// The presentation time of the current frame.
    pub time: i64,
    pub is_discontinuous: bool,
    has_committed: bool,
}

/// Writes the content of received packets to the flow. The data is copied directly to the shared memory.
pub struct Entries<'a> {
    pub(crate) writer: &'a mut Writer,
    pub(crate) state: &'a mut EntryState,
}

impl Entries<'_> {
    /// Adds data to the open entry.
    pub fn append(&mut self, data: &[u8]) -> Result<()> {
        Ok(self.writer.append(data)?)
    }

    /// The size of the open entry in bytes.
    pub fn size(&self) -> usize {
        self.writer.size()
    }

    pub fn commit(&mut self, keyframe: bool, end_of_frame: bool) {
        let discontinuity = std::mem::take(&mut self.state.is_discontinuous) && self.state.has_committed;
        self.state.has_committed = true;
        let time = self.state.time;
        self.writer.commit(EntryInfo {
            presentation_time: time,
            decoding_time: time,
            keyframe,
            discontinuity,
            end_of_frame,
        });
    }

    /// Discards the open entry. The next one gets the flag `discontinuity`.
    pub fn discard(&mut self) {
        self.writer.discard();
        self.state.is_discontinuous = true;
    }
}
