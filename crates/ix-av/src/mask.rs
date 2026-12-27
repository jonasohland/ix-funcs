use std::ops::Range;

use ix_core::video::{Frame, Location};
use ix_proto::v1::native::IX_PIXEL_V210;

use crate::{
    Ink,
    v210::{Group, PIXELS, WORDS},
};

/// The coverage of the pixels in a group, of the last pixel before it and of the first one after it.
type GroupCoverage = [u8; PIXELS + 2];

/// How much of each pixel in a row of the picture is covered. 255 is completely covered.
pub struct Mask {
    width: usize,
    /// Has one more pixel at the left, and at least one more at the right.
    coverage: Vec<u8>,
    /// The pixels that can have a coverage other than 0.
    used: Range<usize>,
}

impl Mask {
    pub fn new(width: u32) -> Self {
        let width = width as usize;
        Self { width, coverage: vec![0; width.next_multiple_of(PIXELS) + 2], used: 0..0 }
    }

    /// Adds the pixels, which start at the position `x`. Pixels outside of the picture are ignored.
    pub fn add(&mut self, x: i32, pixels: &[u8]) {
        let skipped = x.min(0).unsigned_abs() as usize;
        let start = x.max(0) as usize;
        let (Some(pixels), Some(target)) = (pixels.get(skipped..), self.coverage[1..=self.width].get_mut(start..))
        else {
            return;
        };
        let count = pixels.len().min(target.len());
        if count == 0 {
            return;
        }
        target.iter_mut().zip(pixels).for_each(|(sum, pixel)| *sum = sum.saturating_add(*pixel));
        let added = start..start + count;
        self.used =
            if self.used.is_empty() { added } else { self.used.start.min(added.start)..self.used.end.max(added.end) };
    }

    /// Blends the color into a row of a v210 frame on the host and clears the mask.
    ///
    /// The coverage for Cb and Cr is the average of three pixels with the weights 1, 2 and 1.
    pub fn blend(&mut self, frame: &Frame, row: usize, ink: &Ink) {
        let layout = &frame.layout;
        assert!(frame.location == Location::Host && layout.pixel == IX_PIXEL_V210);
        assert!(row < layout.height as usize && self.width == layout.width as usize);
        let used = std::mem::take(&mut self.used);
        if used.is_empty() {
            return;
        }
        let line = unsafe { frame.planes[0].add(row * layout.strides[0] as usize) }.cast::<[u32; WORDS]>();
        // A pixel also changes the chroma of its neighbors.
        for group in used.start.saturating_sub(1) / PIXELS..=used.end.min(self.width - 1) / PIXELS {
            let coverage: &GroupCoverage =
                self.coverage[group * PIXELS..][..PIXELS + 2].try_into().expect("the length is constant");
            if *coverage == [0; PIXELS + 2] {
                continue;
            }
            unsafe {
                let words = line.add(group);
                words.write(blend_group(Group::unpack(words.read()), coverage, ink).pack());
            }
        }
        self.coverage[used.start + 1..=used.end].fill(0);
    }
}

fn blend_group(mut group: Group, coverage: &GroupCoverage, ink: &Ink) -> Group {
    let blend = |sample: &mut u32, color: f32, amount: f32| {
        let old = *sample as f32;
        *sample = (old + (color - old) * amount).round() as u32;
    };
    for (y, covered) in group.y.iter_mut().zip(&coverage[1..]) {
        blend(y, ink.y, ink.opacity * f32::from(*covered) / 255.0);
    }
    for (position, (cb, cr)) in group.cb.iter_mut().zip(&mut group.cr).enumerate() {
        let [left, center, right] = [0, 1, 2].map(|offset| f32::from(coverage[2 * position + offset]));
        let amount = ink.opacity * (left + 2.0 * center + right) / 1020.0;
        blend(cb, ink.cb, amount);
        blend(cr, ink.cr, amount);
    }
    group
}

#[cfg(test)]
mod tests {
    use ix_core::video::{VideoColor, VideoLayout};
    use ix_proto::ToNative;

    use super::*;

    const INK: Ink = Ink { y: 900.0, cb: 600.0, cr: 400.0, opacity: 1.0 };
    const BACKGROUND: Group = Group { y: [100; 6], cb: [500; 3], cr: [500; 3] };

    /// Blends one row and returns its groups.
    fn blend(mask: &mut Mask) -> Vec<Group> {
        let format = ix_testing::format().to_native().unwrap();
        let (layout, color) = (VideoLayout::new(&format).unwrap(), VideoColor::new(&format));
        let mut data = vec![BACKGROUND.pack(); layout.size() / size_of::<[u32; WORDS]>()];
        let planes = [data.as_mut_ptr().cast(), std::ptr::null_mut()];
        mask.blend(&Frame { layout, location: Location::Host, planes, color, ready: std::ptr::null_mut() }, 0, &INK);
        data[..layout.width as usize / PIXELS].iter().map(|words| Group::unpack(*words)).collect()
    }

    #[test]
    fn changes_the_chroma_of_the_neighbors() {
        let mut mask = Mask::new(96);
        // The last pixel of the first group.
        mask.add(5, &[255]);
        let groups = blend(&mut mask);
        assert_eq!(groups[0], Group { y: [100, 100, 100, 100, 100, 900], cb: [500, 500, 525], cr: [500, 500, 475] });
        assert_eq!(groups[1], Group { cb: [525, 500, 500], cr: [475, 500, 500], ..BACKGROUND });
        assert!(groups[2..].iter().all(|group| *group == BACKGROUND));
    }

    #[test]
    fn blends_all_added_pixels_and_clears_the_mask() {
        let mut mask = Mask::new(96);
        mask.add(94, &[255; 9]);
        mask.add(-3, &[255; 5]);
        for (x, pixels) in [(-9, &[255; 9][..]), (96, &[255]), (i32::MAX, &[255]), (i32::MIN, &[255]), (50, &[])] {
            mask.add(x, pixels);
        }
        let y: Vec<_> = blend(&mut mask).iter().flat_map(|group| group.y).collect();
        let expected: Vec<_> = (0..96).map(|x| if [0, 1, 94, 95].contains(&x) { 900 } else { 100 }).collect();
        assert_eq!(y, expected);
        assert!(blend(&mut mask).iter().all(|group| *group == BACKGROUND));
    }
}
