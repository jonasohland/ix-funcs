//! JPEG XS as in RFC 9134, with progressive frames in the codestream packetization mode. The entries are complete
//! codestreams without boxes.

mod boxes;
mod depacketizer;
mod packetizer;
mod picture_header;

pub use boxes::{Color, VideoInformation};
pub use depacketizer::JpegXsDepacketizer;
pub use packetizer::{JpegXsPacketizer, MIN_PACKET_SIZE};
pub use picture_header::PictureHeader;

/// In Hz.
pub const CLOCK_RATE: u32 = 90_000;

const PAYLOAD_HEADER_SIZE: usize = 4;

/// The first bytes of the payload of each packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PayloadHeader {
    is_sequential: bool,
    is_slice_mode: bool,
    is_last: bool,
    /// Is 0 for a progressive frame.
    interlaced: u8,
    /// The number of the frame modulo 32.
    frame: u8,
    /// The SEP counter and the P counter. In the codestream mode, this is the position of the packet in the frame.
    packet: u32,
}

const MAX_PACKETS: usize = 1 << 22;

impl PayloadHeader {
    fn to_bytes(self) -> [u8; PAYLOAD_HEADER_SIZE] {
        let flag = |value: bool, position: u32| u32::from(value) << position;
        let bits = flag(self.is_sequential, 31)
            | flag(self.is_slice_mode, 30)
            | flag(self.is_last, 29)
            | u32::from(self.interlaced) << 27
            | u32::from(self.frame) << 22
            | self.packet;
        bits.to_be_bytes()
    }

    fn parse(payload: &[u8]) -> Option<(Self, &[u8])> {
        let (bytes, data) = payload.split_first_chunk::<PAYLOAD_HEADER_SIZE>()?;
        let bits = u32::from_be_bytes(*bytes);
        let header = Self {
            is_sequential: bits >> 31 != 0,
            is_slice_mode: bits >> 30 & 1 != 0,
            is_last: bits >> 29 & 1 != 0,
            interlaced: (bits >> 27 & 3) as u8,
            frame: (bits >> 22 & 31) as u8,
            packet: bits & (MAX_PACKETS as u32 - 1),
        };
        Some((header, data))
    }
}

#[cfg(test)]
mod tests;
