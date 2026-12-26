use ix_core::{Error, Result, video::VideoFormat};
use ix_proto::v1::native::{
    IX_COLORSPACE_BT601, IX_COLORSPACE_BT709, IX_COLORSPACE_BT2020, IX_COLORSPACE_BT2100, IX_RANGE_FULL,
    IX_RANGE_FULLPROTECT, IX_RANGE_NARROW, ix_color,
};

const CHROMA_ZERO: f32 = 512.0;

/// How RGB is coded as 10-bit YCbCr. `color.hpp` in `native/av` has the same calculation.
#[derive(Clone, Copy, Debug)]
pub struct ColorCoding {
    /// The weights of the colors in Y.
    red: f32,
    green: f32,
    blue: f32,
    /// The code value of black, and the number of code values between black and white.
    y_zero: f32,
    y_range: f32,
    chroma_range: f32,
    /// The limits of the code values.
    min: f32,
    max: f32,
}

impl ColorCoding {
    /// Returns an error if the color space or the range is not known.
    pub fn new(format: &VideoFormat) -> Result<Self> {
        let (red, blue) = match format.colorspace {
            IX_COLORSPACE_BT601 => (0.299, 0.114),
            IX_COLORSPACE_BT709 => (0.2126, 0.0722),
            IX_COLORSPACE_BT2020 | IX_COLORSPACE_BT2100 => (0.2627, 0.0593),
            _ => return Err(Error::Unsupported("the color space is not known".into())),
        };
        let (y_zero, y_range, chroma_range) = match format.range {
            IX_RANGE_NARROW => (64.0, 876.0, 896.0),
            IX_RANGE_FULL | IX_RANGE_FULLPROTECT => (0.0, 1023.0, 1023.0),
            _ => return Err(Error::Unsupported("the range is not known".into())),
        };
        // SDI reserves four code values at both ends.
        let reserved = if format.range == IX_RANGE_FULL { 0.0 } else { 4.0 };
        let green = 1.0 - red - blue;
        Ok(Self { red, green, blue, y_zero, y_range, chroma_range, min: reserved, max: 1023.0 - reserved })
    }

    pub fn ink(&self, color: &ix_color) -> Ink {
        let y = self.red * color.red + self.green * color.green + self.blue * color.blue;
        let cb = (color.blue - y) / (2.0 * (1.0 - self.blue));
        let cr = (color.red - y) / (2.0 * (1.0 - self.red));
        // NaN becomes the minimum.
        let sample = |value: f32| value.max(self.min).min(self.max).round();
        Ink {
            y: sample(self.y_zero + self.y_range * y),
            cb: sample(CHROMA_ZERO + self.chroma_range * cb),
            cr: sample(CHROMA_ZERO + self.chroma_range * cr),
            opacity: color.opacity,
        }
    }
}

/// A color as 10-bit code values without a fraction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ink {
    pub y: f32,
    pub cb: f32,
    pub cr: f32,
    /// From 0 to 1.
    pub opacity: f32,
}

#[cfg(test)]
mod tests {
    use ix_proto::{ToNative, v1::Color};

    use super::*;

    fn codes(colorspace: u32, range: u32, [red, green, blue]: [f32; 3]) -> [f32; 3] {
        let format = VideoFormat { colorspace, range, ..ix_testing::format().to_native().unwrap() };
        let color = ix_color { red, green, blue, ..Color::default().to_native().unwrap() };
        let ink = ColorCoding::new(&format).unwrap().ink(&color);
        [ink.y, ink.cb, ink.cr]
    }

    // The same values as in the tests of `native/av`.
    #[test]
    fn calculates_the_code_values() {
        let bt709 = |color| codes(IX_COLORSPACE_BT709, IX_RANGE_NARROW, color);
        assert_eq!(bt709([0.0; 3]), [64.0, 512.0, 512.0]);
        assert_eq!(bt709([1.0; 3]), [940.0, 512.0, 512.0]);
        assert_eq!(bt709([1.0, 0.0, 0.0]), [250.0, 409.0, 960.0]);
        assert_eq!(bt709([9.0; 3]), [1019.0, 512.0, 512.0]);
        assert_eq!(bt709([-9.0; 3]), [4.0, 512.0, 512.0]);
        assert_eq!(bt709([f32::NAN; 3]), [4.0; 3]);
        assert_eq!(codes(IX_COLORSPACE_BT2020, IX_RANGE_NARROW, [1.0, 0.0, 0.0]), [294.0, 387.0, 960.0]);
        assert_eq!(codes(IX_COLORSPACE_BT709, IX_RANGE_FULL, [1.0; 3]), [1023.0, 512.0, 512.0]);
        assert_eq!(codes(IX_COLORSPACE_BT709, IX_RANGE_FULL, [0.0; 3]), [0.0, 512.0, 512.0]);
        assert_eq!(codes(IX_COLORSPACE_BT709, IX_RANGE_FULLPROTECT, [1.0; 3]), [1019.0, 512.0, 512.0]);
    }

    #[test]
    fn rejects_unknown_formats() {
        let format = ix_testing::format().to_native().unwrap();
        assert!(ColorCoding::new(&VideoFormat { colorspace: 0, ..format }).is_err());
        assert!(ColorCoding::new(&VideoFormat { range: 0, ..format }).is_err());
    }
}
