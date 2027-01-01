use std::ops::Range;

use ix_packet_flow::{EntryInfo, SharedBytes};

use crate::{Clock, HEADER_SIZE, Header, Result};

const MAX_HEAD: usize = 128;

/// The part of a sender that is different for each codec.
pub trait Packetizer: Send {
    /// Prepares the packets of an entry and returns their number.
    fn start(&mut self, entry: SharedBytes) -> Result<usize>;

    /// Adds the bytes before the data to the head, and returns the part of the entry that the packet has. `index` is
    /// the position of the packet in the entry of the last call of `start`.
    fn packet(&self, index: usize, head: &mut Head) -> Range<usize>;
}

/// The first bytes of a packet, which are not in the entry.
#[derive(Clone, Copy, Debug)]
pub struct Head {
    bytes: [u8; MAX_HEAD],
    length: usize,
}

impl Head {
    pub const EMPTY: Self = Self { bytes: [0; MAX_HEAD], length: 0 };

    /// A head has at most 128 bytes with the RTP header.
    pub fn extend(&mut self, bytes: &[u8]) {
        self.bytes[self.length..][..bytes.len()].copy_from_slice(bytes);
        self.length += bytes.len();
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

/// The packets of an entry.
#[derive(Default)]
struct Packets {
    count: usize,
    first_sequence: u16,
    timestamp: u32,
    is_end_of_frame: bool,
}

/// Converts entries to the packets of a stream.
pub struct Sender {
    pub payload_type: u8,
    ssrc: u32,
    clock: Clock,
    next_sequence: u16,
    packets: Packets,
    packetizer: Box<dyn Packetizer>,
}

impl Sender {
    pub fn new(payload_type: u8, ssrc: u32, sequence: u16, clock: Clock, packetizer: Box<dyn Packetizer>) -> Self {
        Self { payload_type, ssrc, clock, next_sequence: sequence, packets: Packets::default(), packetizer }
    }

    pub fn start(&mut self, entry: SharedBytes, info: &EntryInfo) -> Result<usize> {
        let count = self.packetizer.start(entry)?;
        let first_sequence = self.next_sequence;
        self.next_sequence = first_sequence.wrapping_add(count as u16);
        let timestamp = self.clock.timestamp(info.presentation_time);
        self.packets = Packets { count, first_sequence, timestamp, is_end_of_frame: info.end_of_frame };
        Ok(count)
    }

    /// Writes the head of a packet and returns the part of the entry that follows it. `index` is the position of the
    /// packet in the entry of the last call of `start`.
    pub fn packet(&self, index: usize, head: &mut Head) -> Range<usize> {
        let header = Header {
            marker: self.packets.is_end_of_frame && index + 1 == self.packets.count,
            payload_type: self.payload_type,
            sequence: self.packets.first_sequence.wrapping_add(index as u16),
            timestamp: self.packets.timestamp,
            ssrc: self.ssrc,
        };
        *head = Head::EMPTY;
        head.extend(&header.to_bytes());
        self.packetizer.packet(index, head)
    }
}

const _: () = assert!(HEADER_SIZE < MAX_HEAD);
