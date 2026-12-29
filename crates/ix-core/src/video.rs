//! Video formats and the memory of frames.

mod definition;

use std::ffi::c_void;

use ix_proto::{
    InvalidField,
    v1::native::{IX_COLORSPACE_BT2100, IX_PIXEL_V210, IX_RANGE_FULLPROTECT, ix_rational},
};

pub use ix_proto::v1::native::ix_video_format as VideoFormat;

use self::definition::{COLORSPACE, RANGE, TRANSFER};
pub use self::definition::{from_definition, to_definition};
pub(crate) use self::definition::{read_format, same_field};
use crate::{Error, Grain, Result};

/// Checks rules that depend on several fields. `path` is the path of the format in the config.
pub fn check_format(format: &VideoFormat, path: &str) -> Result<(), InvalidField> {
    if format.colorspace == IX_COLORSPACE_BT2100 && format.range == IX_RANGE_FULLPROTECT {
        return Err(InvalidField::new(format!("{path}.range"), "FULLPROTECT is not allowed with BT2100"));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Location {
    Host,
    Gpu,
}

/// How a frame is stored in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoLayout {
    pub pixel: u32,
    pub width: u32,
    pub height: u32,
    /// In bytes. The second plane is the alpha channel.
    pub strides: [u32; 2],
}

impl VideoLayout {
    pub fn new(format: &VideoFormat) -> Result<Self> {
        Self::with_size(format.pixel, format.width, format.height)
    }

    fn with_size(pixel: u32, width: u32, height: u32) -> Result<Self> {
        if pixel != IX_PIXEL_V210 {
            return Err(Error::Unsupported("only v210 is implemented".into()));
        }
        // A v210 line has 128 bytes for each started group of 48 pixels.
        let strides = [width.div_ceil(48) * 128, 0];
        Ok(Self { pixel, width, height, strides })
    }

    pub fn size(&self) -> usize {
        self.strides.iter().map(|stride| *stride as usize * self.height as usize).sum()
    }

    pub(crate) fn check(&self, grain: &Grain) -> Result<()> {
        if grain.size != self.size() {
            return Err(Error::Unsupported(format!("a grain has {} bytes instead of {}", grain.size, self.size())));
        }
        Ok(())
    }
}

/// The color properties of a frame. The values are those of the enums in `ix_proto::v1::native`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoColor {
    pub colorspace: u32,
    pub transfer: u32,
    pub range: u32,
}

impl VideoColor {
    pub fn new(format: &VideoFormat) -> Self {
        Self { colorspace: format.colorspace, transfer: format.transfer, range: format.range }
    }
}

/// The memory of one frame. It can be shared with other processes, so there is no reference to it.
/// A processor must not write to the frame of an input.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub layout: VideoLayout,
    pub location: Location,
    /// The second one is null if the frame has no alpha channel.
    pub planes: [*mut u8; 2],
    pub color: VideoColor,
    /// The `ix_event` after the copy to the GPU, or null. The stream of the processor must wait for it.
    pub ready: *mut c_void,
}

// Another thread can use the memory, for example a worker of a processor.
unsafe impl Send for Frame {}

impl Frame {
    pub(crate) fn new(layout: VideoLayout, color: VideoColor, location: Location, data: *mut u8) -> Self {
        Self { layout, location, planes: [data, std::ptr::null_mut()], color, ready: std::ptr::null_mut() }
    }

    /// A placeholder until the first tick.
    pub(crate) fn empty(location: Location) -> Self {
        let layout = VideoLayout { pixel: IX_PIXEL_V210, width: 0, height: 0, strides: [0, 0] };
        Self::new(layout, VideoColor::DEFAULT, location, std::ptr::null_mut())
    }
}

/// The formats that an input accepts. The memory of the input is allocated for the largest one.
#[derive(Clone, Debug)]
pub enum Accepts {
    Only(VideoFormat),
    /// Each size up to the one of this format. The other fields must be the same.
    Within(VideoFormat),
    /// Each size up to this one, with each rate and color.
    UpTo {
        pixels: Vec<u32>,
        width: u32,
        height: u32,
    },
}

impl Accepts {
    pub(crate) fn check(&self, format: &VideoFormat) -> Result<()> {
        let accepted = match self {
            Self::Only(only) => same(only, format),
            Self::Within(largest) => {
                let VideoFormat { width, height, .. } = *format;
                let fits = width <= largest.width && height <= largest.height;
                fits && same(&VideoFormat { width, height, ..*largest }, format)
            }
            Self::UpTo { pixels, width, height } => {
                pixels.contains(&format.pixel) && format.width <= *width && format.height <= *height
            }
        };
        if accepted {
            return Ok(());
        }
        Err(Error::Format(format!(
            "{}x{} at {}/{} (pixel format {}, {} {} {}) is not accepted",
            format.width,
            format.height,
            format.rate.numerator,
            format.rate.denominator,
            format.pixel,
            COLORSPACE.name_of(format.colorspace),
            TRANSFER.name_of(format.transfer),
            RANGE.name_of(format.range),
        )))
    }

    fn largest_layout(&self) -> Result<Option<VideoLayout>> {
        match self {
            Self::Only(format) | Self::Within(format) => VideoLayout::new(format).map(Some),
            Self::UpTo { pixels, width, height } => {
                let layouts = pixels.iter().map(|pixel| VideoLayout::with_size(*pixel, *width, *height));
                Ok(layouts.collect::<Result<Vec<_>>>()?.into_iter().max_by_key(VideoLayout::size))
            }
        }
    }

    /// The layout and the color of a black frame with the largest accepted size.
    pub(crate) fn largest_frame(&self) -> Result<(VideoLayout, VideoColor)> {
        let layout = self.largest_layout()?;
        let layout = layout.ok_or_else(|| Error::Setup("the input accepts no pixel format".into()))?;
        let color = match self {
            Self::Only(format) | Self::Within(format) => VideoColor::new(format),
            Self::UpTo { .. } => VideoColor::DEFAULT,
        };
        Ok((layout, color))
    }

    pub(crate) fn max_size(&self) -> Result<usize> {
        if let Self::Only(format) | Self::Within(format) = self {
            check_format(format, "format").map_err(|error| Error::Format(error.to_string()))?;
        }
        Ok(self.largest_layout()?.map_or(0, |layout| layout.size()))
    }
}

/// Rates are compared by their value, because 50/1 and 100/2 are the same.
pub fn same_rate(a: ix_rational, b: ix_rational) -> bool {
    let cross = |a: ix_rational, b: ix_rational| u64::from(a.numerator) * u64::from(b.denominator);
    cross(a, b) == cross(b, a)
}

pub fn same(a: &VideoFormat, b: &VideoFormat) -> bool {
    (a.pixel, a.width, a.height) == (b.pixel, b.width, b.height)
        && (a.colorspace, a.transfer, a.range) == (b.colorspace, b.transfer, b.range)
        && same_rate(a.rate, b.rate)
}

#[cfg(test)]
mod tests {
    use ix_proto::v1::native::{
        IX_COLORSPACE_BT709, IX_COLORSPACE_BT2020, IX_RANGE_FULL, IX_RANGE_NARROW, IX_TRANSFER_HLG, IX_TRANSFER_PQ,
        IX_TRANSFER_SDR,
    };

    use super::*;

    pub fn format(colorspace: u32, transfer: u32, range: u32) -> VideoFormat {
        let rate = ix_rational { numerator: 50, denominator: 1 };
        VideoFormat { pixel: IX_PIXEL_V210, width: 1920, height: 1080, rate, colorspace, transfer, range }
    }

    #[test]
    fn an_input_compares_the_color() {
        let accepts = Accepts::Only(format(IX_COLORSPACE_BT709, IX_TRANSFER_SDR, IX_RANGE_NARROW));
        assert!(accepts.check(&format(IX_COLORSPACE_BT709, IX_TRANSFER_SDR, IX_RANGE_NARROW)).is_ok());
        assert!(accepts.check(&format(IX_COLORSPACE_BT2020, IX_TRANSFER_SDR, IX_RANGE_NARROW)).is_err());
        assert!(accepts.check(&format(IX_COLORSPACE_BT709, IX_TRANSFER_HLG, IX_RANGE_NARROW)).is_err());
        assert!(accepts.check(&format(IX_COLORSPACE_BT709, IX_TRANSFER_SDR, IX_RANGE_FULL)).is_err());
        assert!(check_format(&format(IX_COLORSPACE_BT2100, IX_TRANSFER_PQ, IX_RANGE_FULLPROTECT), "format").is_err());
    }

    #[test]
    fn an_input_accepts_smaller_sizes_with_the_same_rate_and_color() {
        let largest = format(IX_COLORSPACE_BT709, IX_TRANSFER_SDR, IX_RANGE_NARROW);
        let accepts = Accepts::Within(largest);
        let is_accepted = |format: VideoFormat| accepts.check(&format).is_ok();
        assert!(is_accepted(largest));
        assert!(is_accepted(VideoFormat { width: 1280, height: 720, ..largest }));
        assert!(!is_accepted(VideoFormat { width: 1922, height: 720, ..largest }));
        assert!(!is_accepted(VideoFormat { width: 1280, height: 1081, ..largest }));
        assert!(!is_accepted(VideoFormat { rate: ix_rational { numerator: 25, denominator: 1 }, ..largest }));
        assert!(!is_accepted(VideoFormat { transfer: IX_TRANSFER_HLG, ..largest }));
        assert_eq!(accepts.max_size().unwrap(), VideoLayout::new(&largest).unwrap().size());
    }

    #[test]
    fn the_largest_frame_needs_the_maximum_size() {
        let largest = format(IX_COLORSPACE_BT2020, IX_TRANSFER_PQ, IX_RANGE_FULL);
        let up_to = |pixels| Accepts::UpTo { pixels, width: largest.width, height: largest.height };
        for (accepts, color) in [
            (Accepts::Only(largest), VideoColor::new(&largest)),
            (Accepts::Within(largest), VideoColor::new(&largest)),
            (up_to(vec![IX_PIXEL_V210]), VideoColor::DEFAULT),
        ] {
            let layout = VideoLayout::new(&largest).unwrap();
            assert_eq!(accepts.largest_frame().unwrap(), (layout, color));
            assert_eq!(accepts.max_size().unwrap(), layout.size());
        }

        let unknown = up_to(vec![IX_PIXEL_V210, u32::MAX]);
        assert!(matches!(unknown.max_size(), Err(Error::Unsupported(_))));
        let nothing = up_to(vec![]);
        assert_eq!(nothing.max_size().unwrap(), 0);
        assert!(matches!(nothing.largest_frame(), Err(Error::Setup(_))));
    }
}
