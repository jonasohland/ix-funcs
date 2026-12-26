//! Blends a color into v210 video.

use ix_core::video::{Frame, VideoFormat};
use ix_proto::v1::native::{IX_COLORSPACE_BT601, IX_COLORSPACE_BT709, IX_RANGE_FULL, IX_RANGE_NARROW};

use crate::proto::native::ix_video_text_color;

/// v210 stores six pixels in four words.
const GROUP_PIXELS: usize = 6;
const GROUP_WORDS: usize = 4;

/// The positions of the samples in a group, as the word and the number of bits. Cb and Cr are at the
/// position of the pixels 0, 2 and 4.
const Y: [(usize, u32); 6] = [(0, 10), (1, 0), (1, 20), (2, 10), (3, 0), (3, 20)];
const CB: [(usize, u32); 3] = [(0, 0), (1, 10), (2, 20)];
const CR: [(usize, u32); 3] = [(0, 20), (2, 0), (3, 10)];

/// How RGB is coded as 10-bit YCbCr. `color.cpp` in `native/av` has the same calculation.
pub struct ColorCoding {
    red: f32,
    blue: f32,
    y_zero: f32,
    y_range: f32,
    chroma_range: f32,
    min: f32,
    max: f32,
}

impl ColorCoding {
    pub fn new(format: &VideoFormat) -> Self {
        let (red, blue) = match format.colorspace {
            IX_COLORSPACE_BT601 => (0.299, 0.114),
            IX_COLORSPACE_BT709 => (0.2126, 0.0722),
            _ => (0.2627, 0.0593),
        };
        let (y_zero, y_range, chroma_range) = match format.range {
            IX_RANGE_NARROW => (64.0, 876.0, 896.0),
            _ => (0.0, 1023.0, 1023.0),
        };
        // SDI reserves four code values at both ends.
        let reserved = if format.range == IX_RANGE_FULL { 0.0 } else { 4.0 };
        Self { red, blue, y_zero, y_range, chroma_range, min: reserved, max: 1023.0 - reserved }
    }

    pub fn ink(&self, color: &ix_video_text_color) -> Ink {
        let y = self.red * color.red + (1.0 - self.red - self.blue) * color.green + self.blue * color.blue;
        let cb = (color.blue - y) / (2.0 * (1.0 - self.blue));
        let cr = (color.red - y) / (2.0 * (1.0 - self.red));
        let sample = |value: f32| value.clamp(self.min, self.max).round();
        Ink {
            y: sample(self.y_zero + self.y_range * y),
            cb: sample(512.0 + self.chroma_range * cb),
            cr: sample(512.0 + self.chroma_range * cr),
            opacity: color.opacity,
        }
    }
}

/// A color as code values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ink {
    y: f32,
    cb: f32,
    cr: f32,
    opacity: f32,
}

/// How much of each pixel in a row of the picture is covered.
pub struct Mask {
    width: usize,
    /// Has one more pixel at the left, and at least one more at the right.
    coverage: Vec<u8>,
}

impl Mask {
    pub fn new(width: u32) -> Self {
        let width = width as usize;
        Self { width, coverage: vec![0; width.next_multiple_of(GROUP_PIXELS) + 2] }
    }

    /// Adds the pixels, which start at the position `x`. Pixels outside of the picture are ignored.
    pub fn add(&mut self, x: i32, pixels: &[u8]) {
        let skipped = x.min(0).unsigned_abs() as usize;
        let start = x.max(0) as usize;
        let (Some(pixels), Some(target)) = (pixels.get(skipped..), self.coverage[1..=self.width].get_mut(start..))
        else {
            return;
        };
        target.iter_mut().zip(pixels).for_each(|(sum, pixel)| *sum = sum.saturating_add(*pixel));
    }

    /// Blends the color into a row of the frame and clears the mask. No pixels outside of `from` to `to`
    /// were added.
    ///
    /// The coverage for Cb and Cr is the average of three pixels with the weights 1, 2 and 1.
    pub fn blend(&mut self, frame: &Frame, row: usize, from: i32, to: i32, ink: &Ink) {
        let from = from.clamp(0, self.width as i32) as usize;
        let to = to.clamp(0, self.width as i32) as usize;
        if from >= to {
            return;
        }
        assert!(row < frame.layout.height as usize && self.width == frame.layout.width as usize);
        let line = unsafe { frame.planes[0].add(row * frame.layout.strides[0] as usize) }.cast::<[u32; GROUP_WORDS]>();
        // A pixel also changes the chroma of its neighbors.
        for group in from.saturating_sub(1) / GROUP_PIXELS..=to.min(self.width - 1) / GROUP_PIXELS {
            // Begins with the last pixel of the group before.
            let coverage: &[u8; GROUP_PIXELS + 2] =
                self.coverage[group * GROUP_PIXELS..][..GROUP_PIXELS + 2].try_into().expect("the length is constant");
            if *coverage == [0; GROUP_PIXELS + 2] {
                continue;
            }
            unsafe {
                let words = line.add(group);
                words.write(blend_group(words.read(), coverage, ink));
            }
        }
        self.coverage[from + 1..=to].fill(0);
    }
}

fn blend_group(mut words: [u32; GROUP_WORDS], coverage: &[u8; GROUP_PIXELS + 2], ink: &Ink) -> [u32; GROUP_WORDS] {
    let mut blend = |(word, shift): (usize, u32), color: f32, amount: f32| {
        let old = (words[word] >> shift & 0x3ff) as f32;
        let new = (old + (color - old) * amount).round() as u32;
        words[word] = words[word] & !(0x3ff << shift) | new << shift;
    };
    for (position, sample) in Y.into_iter().enumerate() {
        blend(sample, ink.y, ink.opacity * f32::from(coverage[position + 1]) / 255.0);
    }
    for (position, (cb, cr)) in CB.into_iter().zip(CR).enumerate() {
        let [left, center, right] = [0, 1, 2].map(|offset| f32::from(coverage[2 * position + offset]));
        let amount = ink.opacity * (left + 2.0 * center + right) / 1020.0;
        blend(cb, ink.cb, amount);
        blend(cr, ink.cr, amount);
    }
    words
}
