use std::sync::atomic::Ordering::Relaxed;

use crate::layout::Descriptor;

const FIRST_FRAGMENT: u32 = 1 << 0;
const LAST_FRAGMENT: u32 = 1 << 1;
const KEYFRAME: u32 = 1 << 2;
const DISCONTINUITY: u32 = 1 << 3;
const END_OF_FRAME: u32 = 1 << 4;

/// What the writer knows about a coded frame or NAL unit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntryInfo {
    /// In nanoseconds.
    pub presentation_time: i64,
    /// In nanoseconds.
    pub decoding_time: i64,
    /// A decoder can start here. With NAL units, only the first one of the frame has this flag, for example a
    /// parameter set. All audio frames that can be decoded independently have it.
    pub keyframe: bool,
    /// Data is missing between the previous entry and this one, for example because of a lost RTP packet.
    pub discontinuity: bool,
    /// The last entry of a frame. Is always set if the entries are complete frames.
    pub end_of_frame: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Increases with each entry, by the number of slots that the entry uses.
    pub index: u64,
    /// TAI time in nanoseconds.
    pub commit_time: u64,
    pub info: EntryInfo,
}

/// A copy of a descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fragment {
    pub entry: Entry,
    pub size: usize,
    pub is_first: bool,
    pub is_last: bool,
}

impl Fragment {
    /// `entry.index` is the index of the slot.
    pub fn store(&self, descriptor: &Descriptor) {
        let Entry { index, commit_time, info } = self.entry;
        let flags = [
            (self.is_first, FIRST_FRAGMENT),
            (self.is_last, LAST_FRAGMENT),
            (info.keyframe, KEYFRAME),
            (info.discontinuity, DISCONTINUITY),
            (info.end_of_frame, END_OF_FRAME),
        ];
        let flags = flags.into_iter().filter(|(is_set, _)| *is_set).fold(0, |flags, (_, flag)| flags | flag);
        descriptor.index.store(index, Relaxed);
        descriptor.size.store(self.size as u32, Relaxed);
        descriptor.flags.store(flags, Relaxed);
        descriptor.presentation_time.store(info.presentation_time, Relaxed);
        descriptor.decoding_time.store(info.decoding_time, Relaxed);
        descriptor.commit_time.store(commit_time, Relaxed);
    }

    /// The values can be from different entries if the writer changes the descriptor at the same time.
    pub fn load(descriptor: &Descriptor) -> Self {
        let flags = descriptor.flags.load(Relaxed);
        let has = |flag| flags & flag != 0;
        let info = EntryInfo {
            presentation_time: descriptor.presentation_time.load(Relaxed),
            decoding_time: descriptor.decoding_time.load(Relaxed),
            keyframe: has(KEYFRAME),
            discontinuity: has(DISCONTINUITY),
            end_of_frame: has(END_OF_FRAME),
        };
        let index = descriptor.index.load(Relaxed);
        Self {
            entry: Entry { index, commit_time: descriptor.commit_time.load(Relaxed), info },
            size: descriptor.size.load(Relaxed) as usize,
            is_first: has(FIRST_FRAGMENT),
            is_last: has(LAST_FRAGMENT),
        }
    }
}
