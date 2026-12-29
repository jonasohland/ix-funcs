//! The boxes before each codestream, see ISO/IEC 21122-3: a video support box `jpvs`, which contains the boxes `jpvi`
//! and `jxpl`, and a color specification box `colr`.

use super::PictureHeader;
use crate::{Error, FrameRate, Result};

pub const BOXES_SIZE: usize = 60;

const VIDEO_SUPPORT: &[u8; 4] = b"jpvs";
const VIDEO_INFORMATION: &[u8; 4] = b"jpvi";
const PROFILE_AND_LEVEL: &[u8; 4] = b"jxpl";
const COLOR_SPECIFICATION: &[u8; 4] = b"colr";
const BOX_HEADER_SIZE: usize = 8;

/// 4:2:2 with 10 bits. The upper bit marks the field as valid.
const SAMPLES: u16 = 1 << 15 | (10 - 1) << 4;
/// The color is described with the code points of ITU-T H.273.
const CODE_POINTS: u8 = 5;

/// Code points of ITU-T H.273.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub primaries: u16,
    pub transfer: u16,
    pub matrix: u16,
    pub is_full_range: bool,
}

/// What the boxes have in addition to the values of the picture header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoInformation {
    pub frame_rate: FrameRate,
    /// The maximum, in Mbit/s.
    pub bit_rate: u32,
    pub color: Color,
}

impl VideoInformation {
    pub(super) fn to_boxes(self, header: &PictureHeader) -> Result<[u8; BOXES_SIZE]> {
        let mut boxes = Vec::with_capacity(BOXES_SIZE);
        let mut start = |size: u32, name: &[u8; 4], content: &[&[u8]]| {
            boxes.extend(size.to_be_bytes());
            boxes.extend(name);
            content.iter().for_each(|part| boxes.extend(*part));
        };
        start(42, VIDEO_SUPPORT, &[]);
        let time_code = [0; 4];
        let frame_rate = frame_rate_field(self.frame_rate)?.to_be_bytes();
        start(22, VIDEO_INFORMATION, &[&self.bit_rate.to_be_bytes(), &frame_rate, &SAMPLES.to_be_bytes(), &time_code]);
        start(12, PROFILE_AND_LEVEL, &[&header.profile.to_be_bytes(), &header.level.to_be_bytes()]);
        let Color { primaries, transfer, matrix, is_full_range } = self.color;
        start(
            18,
            COLOR_SPECIFICATION,
            &[
                &[CODE_POINTS, 0, 0],
                &primaries.to_be_bytes(),
                &transfer.to_be_bytes(),
                &matrix.to_be_bytes(),
                &[u8::from(is_full_range) << 7],
            ],
        );
        Ok(boxes.try_into().expect("the sizes of the boxes are fixed"))
    }

    pub(super) fn check(self) -> Result<()> {
        frame_rate_field(self.frame_rate).map(drop)
    }
}

/// `frat` for progressive video. It has a number of frames and a code for the denominator.
fn frame_rate_field(FrameRate { numerator, denominator }: FrameRate) -> Result<u32> {
    let (frames, code) = if denominator > 0 && numerator.is_multiple_of(denominator) {
        (numerator / denominator, 1)
    } else if denominator > 0
        && let scaled = u64::from(numerator) * 1001
        && scaled.is_multiple_of(u64::from(denominator) * 1000)
    {
        ((scaled / (u64::from(denominator) * 1000)) as u32, 2)
    } else {
        (0, 0)
    };
    if !(1..=u32::from(u16::MAX)).contains(&frames) {
        return Err(Error::Unsupported(format!("JPEG XS with {numerator}/{denominator} frames per second")));
    }
    Ok(code << 24 | frames)
}

/// Returns the data after the boxes.
pub fn skip_boxes(mut data: &[u8]) -> Result<&[u8]> {
    let error = || Error::Damaged("the first packet of a frame has no complete boxes".into());
    while let Some((header, _)) = data.split_first_chunk::<BOX_HEADER_SIZE>() {
        let name = &header[4..];
        if name != VIDEO_SUPPORT && name != COLOR_SPECIFICATION {
            return Ok(data);
        }
        let size = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        if size < BOX_HEADER_SIZE {
            return Err(error());
        }
        data = data.get(size..).ok_or_else(error)?;
    }
    Err(error())
}
