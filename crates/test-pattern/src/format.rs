use ix_core::video::VideoFormat;
use ix_proto::v1::native::{IX_COLORSPACE_BT709, IX_PIXEL_V210, IX_RANGE_NARROW, IX_TRANSFER_SDR, ix_rational};

use crate::Result;

const DEFAULT: &str = "1920x1080@50";

/// Reads a format such as `1280x720@50` or `1920x1080@60000/1001`.
pub fn parse_format(text: Option<&str>) -> Result<VideoFormat> {
    let text = text.unwrap_or(DEFAULT);
    let parts = text.split_once('@').and_then(|(size, rate)| Some((size.split_once('x')?, rate)));
    let ((width, height), rate) = parts.ok_or_else(|| format!("{text} is not <width>x<height>@<rate>"))?;
    let (numerator, denominator) = rate.split_once('/').unwrap_or((rate, "1"));
    let format = VideoFormat {
        pixel: IX_PIXEL_V210,
        width: width.parse()?,
        height: height.parse()?,
        rate: ix_rational { numerator: numerator.parse()?, denominator: denominator.parse()? },
        colorspace: IX_COLORSPACE_BT709,
        transfer: IX_TRANSFER_SDR,
        range: IX_RANGE_NARROW,
    };
    if [format.width, format.height, format.rate.numerator, format.rate.denominator].contains(&0) {
        return Err(format!("{text} has a zero").into());
    }
    if !format.width.is_multiple_of(2) {
        return Err(format!("the width of {text} is not even").into());
    }
    Ok(format)
}

const NANOSECONDS: u128 = 1_000_000_000;

/// The last index whose time is not after `time`, which is in nanoseconds.
pub fn index_at(time: u64, rate: ix_rational) -> u64 {
    (u128::from(time) * u128::from(rate.numerator) / (u128::from(rate.denominator) * NANOSECONDS)) as u64
}

/// The time of an index in nanoseconds, rounded up.
pub fn time_of(index: u64, rate: ix_rational) -> u64 {
    (u128::from(index) * u128::from(rate.denominator) * NANOSECONDS).div_ceil(rate.numerator.into()) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_formats() {
        let read = |text| {
            let VideoFormat { width, height, rate, .. } = parse_format(text).unwrap();
            (width, height, rate.numerator, rate.denominator)
        };
        assert_eq!(read(None), (1920, 1080, 50, 1));
        assert_eq!(read(Some("1280x720@50")), (1280, 720, 50, 1));
        assert_eq!(read(Some("1920x1080@60000/1001")), (1920, 1080, 60_000, 1001));
        for text in ["", "1280x720", "1280@50", "x720@50", "1280x720@", "1280x720@0", "1280x720@50/0", "1281x720@50"] {
            assert!(parse_format(Some(text)).is_err(), "{text}");
        }
    }

    #[test]
    fn converts_between_indexes_and_times() {
        const NOW: u64 = 1_798_000_000_000_000_000;
        for (numerator, denominator) in [(50, 1), (25, 1), (60, 1), (60_000, 1001), (24_000, 1001)] {
            let rate = ix_rational { numerator, denominator };
            let first = index_at(NOW, rate);
            for index in first..first + 100 {
                let time = time_of(index, rate);
                assert_eq!((index_at(time, rate), index_at(time - 1, rate)), (index, index - 1));
            }
            assert!(time_of(first, rate) <= NOW && time_of(first + 1, rate) > NOW);
        }
        let rate = ix_rational { numerator: 25, denominator: 1 };
        assert_eq!((index_at(79_999_999, rate), time_of(2, rate)), (1, 80_000_000));
    }
}
