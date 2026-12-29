use crate::{Error, Result};

const START_OF_CODESTREAM: u16 = 0xff10;
const CAPABILITIES: u16 = 0xff50;
const PICTURE_HEADER: u16 = 0xff12;

/// The fields of the picture header of a codestream that RTP needs, see ISO/IEC 21122-1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PictureHeader {
    /// The size of the codestream in bytes, or 0 if it is not known.
    pub size: u32,
    /// Ppih.
    pub profile: u16,
    /// Plev, with the sublevel.
    pub level: u16,
    pub width: u16,
    pub height: u16,
}

impl PictureHeader {
    pub fn parse(codestream: &[u8]) -> Result<Self> {
        let half = |position: usize| {
            let bytes = codestream.get(position..position + 2);
            bytes.map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
        };
        let error = || Error::Damaged("the codestream has no picture header".into());
        if half(0) != Some(START_OF_CODESTREAM) {
            return Err(Error::Damaged("the codestream does not start with SOC".into()));
        }
        let mut position = 2;
        while half(position) == Some(CAPABILITIES) {
            position += 2 + usize::from(half(position + 2).ok_or_else(error)?);
        }
        if half(position) != Some(PICTURE_HEADER) {
            return Err(error());
        }
        let field = |offset: usize| half(position + 4 + offset).ok_or_else(error);
        Ok(Self {
            size: u32::from(field(0)?) << 16 | u32::from(field(2)?),
            profile: field(4)?,
            level: field(6)?,
            width: field(8)?,
            height: field(10)?,
        })
    }
}
