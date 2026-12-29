use super::{PayloadHeader, PictureHeader, boxes::skip_boxes};
use crate::{Depacketizer, Entries, Error, Result};

pub struct JpegXsDepacketizer {
    width: u32,
    height: u32,
    /// The packet that continues the open entry, or `None` until the next frame starts.
    next: Option<PacketPosition>,
    /// The size in the picture header. Data after the end of the codestream is padding.
    size: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PacketPosition {
    frame: u8,
    packet: u32,
}

impl JpegXsDepacketizer {
    /// Frames with another size are not accepted.
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height, next: None, size: 0 }
    }

    /// Returns the start of the codestream.
    fn start<'a>(&mut self, data: &'a [u8]) -> Result<&'a [u8]> {
        let data = skip_boxes(data)?;
        let header = PictureHeader::parse(data)?;
        if (u32::from(header.width), u32::from(header.height)) != (self.width, self.height) {
            let PictureHeader { width, height, .. } = header;
            let Self { width: expected_width, height: expected_height, .. } = self;
            let reason = format!("a frame with {width}x{height} instead of {expected_width}x{expected_height}");
            return Err(Error::Unsupported(reason));
        }
        self.size = match header.size {
            0 => usize::MAX,
            size => size as usize,
        };
        Ok(data)
    }
}

impl Depacketizer for JpegXsDepacketizer {
    fn packet(&mut self, marker: bool, payload: &[u8], entries: &mut Entries) -> Result<()> {
        let expected = self.next.take();
        let (header, mut data) =
            PayloadHeader::parse(payload).ok_or_else(|| Error::Damaged("a packet has no payload header".into()))?;
        if header.is_slice_mode {
            return Err(Error::Unsupported("the slice packetization mode of JPEG XS".into()));
        }
        if header.interlaced != 0 {
            return Err(Error::Unsupported("interlaced JPEG XS".into()));
        }
        let position = PacketPosition { frame: header.frame, packet: header.packet };
        if header.packet == 0 {
            if expected.is_some() {
                entries.discard();
            }
            data = self.start(data)?;
        } else if expected.is_none() {
            // The start of this frame was lost.
            return Ok(());
        } else if expected != Some(position) {
            return Err(Error::Damaged("the packet counter of a frame is wrong".into()));
        }
        entries.append(&data[..data.len().min(self.size - entries.size())])?;
        if !marker {
            self.next = Some(PacketPosition { packet: header.packet + 1, ..position });
            return Ok(());
        }
        if self.size != usize::MAX && entries.size() < self.size {
            let reason = format!("a codestream has {} bytes instead of {}", entries.size(), self.size);
            return Err(Error::Damaged(reason));
        }
        entries.commit(true, true);
        Ok(())
    }

    fn lost(&mut self) {
        self.next = None;
    }
}
