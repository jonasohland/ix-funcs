use std::ops::Range;

use ix_packet_flow::SharedBytes;

use super::{MAX_PACKETS, PAYLOAD_HEADER_SIZE, PayloadHeader, PictureHeader, VideoInformation, boxes::BOXES_SIZE};
use crate::{Error, HEADER_SIZE, Head, Packetizer, Result};

/// The size of the data in a packet is a multiple of this in VSF TR-08.
const DATA_ALIGNMENT: usize = 8;
/// The first packet needs space for the boxes and the picture header.
pub const MIN_PACKET_SIZE: usize = 256;

const MAX_PICTURE_HEADER_END: usize = 256;

pub struct JpegXsPacketizer {
    video: VideoInformation,
    /// The number of bytes in each packet except the last one, with the boxes.
    data_size: usize,
    boxes: [u8; BOXES_SIZE],
    entry_size: usize,
    count: usize,
    frame: u8,
}

impl JpegXsPacketizer {
    /// `packet_size` is the maximum size of an RTP packet in bytes.
    pub fn new(video: VideoInformation, packet_size: usize) -> Result<Self> {
        if packet_size < MIN_PACKET_SIZE {
            return Err(Error::Unsupported(format!("JPEG XS in packets with {packet_size} bytes")));
        }
        video.check()?;
        let data_size = (packet_size - HEADER_SIZE - PAYLOAD_HEADER_SIZE) / DATA_ALIGNMENT * DATA_ALIGNMENT;
        Ok(Self { video, data_size, boxes: [0; BOXES_SIZE], entry_size: 0, count: 0, frame: 0 })
    }
}

impl Packetizer for JpegXsPacketizer {
    fn start(&mut self, entry: SharedBytes) -> Result<usize> {
        let mut headers = [0; MAX_PICTURE_HEADER_END];
        let boxes = self.video.to_boxes(&PictureHeader::parse(entry.copy_start(&mut headers))?)?;
        let size = entry.len();
        let count = (BOXES_SIZE + size).div_ceil(self.data_size);
        if count > MAX_PACKETS {
            return Err(Error::Unsupported(format!("a JPEG XS frame with {size} bytes")));
        }
        self.boxes = boxes;
        self.entry_size = size;
        self.count = count;
        self.frame = (self.frame + 1) % 32;
        Ok(count)
    }

    fn packet(&self, index: usize, head: &mut Head) -> Range<usize> {
        let header = PayloadHeader {
            is_sequential: true,
            is_slice_mode: false,
            is_last: index + 1 == self.count,
            interlaced: 0,
            frame: self.frame,
            packet: index as u32,
        };
        head.extend(&header.to_bytes());
        if index == 0 {
            head.extend(&self.boxes);
        }
        let start = (index * self.data_size).saturating_sub(BOXES_SIZE);
        let end = ((index + 1) * self.data_size - BOXES_SIZE).min(self.entry_size);
        start..end
    }
}
