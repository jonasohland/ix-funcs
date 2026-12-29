use std::ops::Range;

/// Without contributing sources and extensions.
pub const HEADER_SIZE: usize = 12;

const VERSION: u8 = 2;
const MARKER: u8 = 0x80;

/// The header of an RTP packet, see RFC 3550.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub marker: bool,
    pub payload_type: u8,
    pub sequence: u16,
    pub timestamp: u32,
    pub ssrc: u32,
}

impl Header {
    pub fn to_bytes(self) -> [u8; HEADER_SIZE] {
        let mut bytes = [0; HEADER_SIZE];
        bytes[0] = VERSION << 6;
        bytes[1] = self.payload_type | if self.marker { MARKER } else { 0 };
        bytes[2..4].copy_from_slice(&self.sequence.to_be_bytes());
        bytes[4..8].copy_from_slice(&self.timestamp.to_be_bytes());
        bytes[8..12].copy_from_slice(&self.ssrc.to_be_bytes());
        bytes
    }

    /// Returns the header and the position of the payload, or `None` if this is not a valid RTP packet.
    pub fn parse(packet: &[u8]) -> Option<(Self, Range<usize>)> {
        let header = packet.first_chunk::<HEADER_SIZE>()?;
        if header[0] >> 6 != VERSION {
            return None;
        }
        let mut start = HEADER_SIZE + usize::from(header[0] & 0x0f) * 4;
        if header[0] & 0x10 != 0 {
            let words = packet.get(start + 2..start + 4)?;
            start += 4 + usize::from(u16::from_be_bytes([words[0], words[1]])) * 4;
        }
        let mut end = packet.len();
        if header[0] & 0x20 != 0 {
            let padding = usize::from(packet[end - 1]);
            end = end.checked_sub(padding).filter(|_| padding > 0)?;
        }
        if start > end {
            return None;
        }
        let word = |position: usize| u32::from_be_bytes(std::array::from_fn(|index| header[position + index]));
        let header = Self {
            marker: header[1] & MARKER != 0,
            payload_type: header[1] & !MARKER,
            sequence: u16::from_be_bytes([header[2], header[3]]),
            timestamp: word(4),
            ssrc: word(8),
        };
        Some((header, start..end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: Header =
        Header { marker: true, payload_type: 98, sequence: 0x1234, timestamp: 0x5678_9abc, ssrc: 0xdef0_1122 };
    const BYTES: [u8; 12] = [0x80, 0xe2, 0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0, 0x11, 0x22];

    #[test]
    fn converts_a_header() {
        assert_eq!(HEADER.to_bytes(), BYTES);
        assert_eq!(Header::parse(&BYTES), Some((HEADER, 12..12)));
        let without_marker = Header { marker: false, ..HEADER };
        assert_eq!(Header::parse(&without_marker.to_bytes()), Some((without_marker, 12..12)));
    }

    #[test]
    fn finds_the_payload() {
        let mut packet = BYTES.to_vec();
        packet[0] |= 0x30 | 1;
        packet.extend([0; 4]);
        packet.extend([0, 0, 0, 2]);
        packet.extend([0; 8]);
        packet.extend([1, 2, 3, 0, 2]);
        assert_eq!(Header::parse(&packet), Some((HEADER, 28..31)));
        // The payload can be empty.
        packet.truncate(28);
        packet.push(1);
        assert_eq!(Header::parse(&packet), Some((HEADER, 28..28)));
    }

    #[test]
    fn rejects_damaged_packets() {
        assert_eq!(Header::parse(&BYTES[..11]), None);
        assert_eq!(Header::parse(&[&[0x40], &BYTES[1..]].concat()), None);
        // Contributing sources, an extension or padding that the packet does not have.
        for first in [0x81, 0x90, 0xa0] {
            assert_eq!(Header::parse(&[&[first], &BYTES[1..]].concat()), None, "{first:#x}");
        }
        assert_eq!(Header::parse(&[&[0x90], &BYTES[1..], &[0, 0, 0, 1]].concat()), None);
        assert_eq!(Header::parse(&[&[0xa0], &BYTES[1..], &[0]].concat()), None);
    }
}
