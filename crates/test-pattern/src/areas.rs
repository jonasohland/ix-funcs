//! Rectangles with one color in a v210 picture.

use crate::{BLACK, Result, parse_color, parse_numbers};

/// The colors that a part of a frame must have.
pub struct Picture(Vec<Area>);

struct Area {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    /// Y, Cb and Cr.
    color: [u32; 3],
}

impl Picture {
    /// Reads areas such as `0,0,960,540=200,400,600` with spaces between them.
    pub fn parse(text: &str) -> Result<Self> {
        let areas = text.split_whitespace().map(Area::parse).collect::<Result<Vec<_>>>()?;
        if areas.is_empty() {
            return Err("a picture has no areas".into());
        }
        Ok(Self(areas))
    }

    pub fn fits(&self, width: u32, height: u32) -> bool {
        let is_inside = |start: u32, length, size| start.checked_add(length).is_some_and(|end| end <= size);
        self.0.iter().all(|area| is_inside(area.x, area.width, width) && is_inside(area.y, area.height, height))
    }

    /// Describes the first sample that differs from its color by more than the tolerance. `word` returns a
    /// word of a frame with this width.
    pub fn find_error(&self, word: impl Fn(usize) -> u32, width: u32, tolerance: u32) -> Option<String> {
        self.0.iter().find_map(|area| area.find_error(&word, width, tolerance))
    }
}

impl Area {
    fn parse(text: &str) -> Result<Self> {
        let (area, color) = text.split_once('=').ok_or_else(|| format!("the area {text} has no ="))?;
        let [x, y, width, height] = parse_numbers(area)?;
        if width == 0 || height == 0 {
            return Err(format!("the area {text} is empty").into());
        }
        if !x.is_multiple_of(2) || !width.is_multiple_of(2) {
            return Err(format!("the x or the width of the area {text} is not even").into());
        }
        let color = if color == "black" { BLACK } else { parse_color(color)? };
        Ok(Self { x, y, width, height, color })
    }

    fn find_error(&self, word: &impl Fn(usize) -> u32, width: u32, tolerance: u32) -> Option<String> {
        let line_words = width.div_ceil(48) as usize * 32;
        for y in self.y..self.y + self.height {
            // The samples of a line are Cb, Y, Cr, Y, and so on.
            let sample = |position: u32| {
                let (index, shift) = (position / 3, position % 3 * 10);
                word(y as usize * line_words + index as usize) >> shift & 0x3ff
            };
            for x in (self.x..self.x + self.width).step_by(2) {
                let [cb, y0, cr, y1] = [0, 1, 2, 3].map(|offset| sample(x * 2 + offset));
                for (x, color) in [(x, [y0, cb, cr]), (x + 1, [y1, cb, cr])] {
                    if color.iter().zip(self.color).any(|(sample, expected)| sample.abs_diff(expected) > tolerance) {
                        return Some(format!("the pixel {x},{y} is {color:?} instead of {:?}", self.color));
                    }
                }
            }
        }
        None
    }
}

/// Compares the grains of a flow with pictures that follow one after the other.
pub struct Sequence<'a> {
    pictures: &'a [Picture],
    /// The number of pictures that have begun.
    pub begun: usize,
    /// The number of grains with the last picture that has begun.
    pub count: u64,
}

impl<'a> Sequence<'a> {
    pub fn new(pictures: &'a [Picture]) -> Self {
        Self { pictures, begun: 0, count: 0 }
    }

    /// The picture after the last one that has begun.
    pub fn next(&self) -> Option<&'a Picture> {
        self.pictures.get(self.begun)
    }

    /// Adds a grain. `find_error` compares it with a picture. The grain must have the last picture that has
    /// begun or the next one.
    pub fn add(&mut self, find_error: impl Fn(&Picture) -> Option<String>) -> Result<(), String> {
        let mut errors = Vec::new();
        if let Some(current) = self.begun.checked_sub(1) {
            let Some(error) = find_error(&self.pictures[current]) else {
                self.count += 1;
                return Ok(());
            };
            errors.push(format!("not picture {}: {error}", self.begun));
        }
        if let Some(next) = self.next() {
            let Some(error) = find_error(next) else {
                self.begun += 1;
                self.count = 1;
                return Ok(());
            };
            errors.push(format!("not picture {}: {error}", self.begun + 1));
        }
        Err(errors.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Pattern;

    const RED: [u32; 3] = [250, 409, 960];
    /// The line has 64 words, and only 200 of its samples are used.
    const WIDTH: u32 = 50;
    const HEIGHT: u32 = 4;

    /// A black frame with one colored area.
    fn frame(area: &str) -> Vec<u32> {
        let area = Area::parse(area).unwrap();
        let mut samples: Vec<u32> = [512, 64, 512, 64].repeat(48 * HEIGHT as usize);
        for y in area.y..area.y + area.height {
            for x in area.x..area.x + area.width {
                let line = y as usize * 192;
                let pair = line + x as usize / 2 * 4;
                samples[line + x as usize * 2 + 1] = area.color[0];
                samples[pair] = area.color[1];
                samples[pair + 2] = area.color[2];
            }
        }
        samples.chunks(3).map(|word| word[0] | word[1] << 10 | word[2] << 20).collect()
    }

    fn error(frame: &[u32], picture: &str, tolerance: u32) -> Option<String> {
        Picture::parse(picture).unwrap().find_error(|index| frame[index], WIDTH, tolerance)
    }

    #[test]
    fn finds_the_first_wrong_pixel() {
        let frame = frame("4,1,46,2=250,409,960");
        let around = "0,0,50,1=black 0,1,4,2=black 0,3,50,1=black";
        assert_eq!(error(&frame, &format!("{around} 4,1,46,2=250,409,960"), 0), None);
        let wrong = |x, y, color: [u32; 3], expected: [u32; 3]| {
            Some(format!("the pixel {x},{y} is {color:?} instead of {expected:?}"))
        };
        assert_eq!(error(&frame, "2,1,4,1=black", 0), wrong(4, 1, RED, BLACK));
        assert_eq!(error(&frame, "4,1,46,3=250,409,960", 0), wrong(4, 3, BLACK, RED));
        assert_eq!(error(&frame, "48,2,2,1=black", 0), wrong(48, 2, RED, BLACK));
    }

    #[test]
    fn compares_each_sample_with_the_tolerance() {
        let frame = frame("0,0,2,1=250,409,960");
        for color in ["248,409,960", "250,411,960", "250,409,962", "252,407,958"] {
            assert_eq!(error(&frame, &format!("0,0,2,1={color}"), 2), None);
            assert!(error(&frame, &format!("0,0,2,1={color}"), 1).is_some());
        }
        let mut odd = frame;
        odd[1] ^= 1;
        assert!(error(&odd, "0,0,2,1=250,409,960", 0).unwrap().starts_with("the pixel 1,0 "));
    }

    #[test]
    fn a_flat_pattern_has_one_color() {
        let word = |index| Pattern::flat(RED).word(0, index);
        assert_eq!(Picture::parse("0,0,50,4=250,409,960").unwrap().find_error(word, WIDTH, 0), None);
    }

    #[test]
    fn checks_the_areas() {
        for text in ["", "0,0,2,2", "0,0,2=black", "1,0,2,2=black", "0,0,3,2=black", "0,0,0,2=black", "0,0,2,2=bits"] {
            assert!(Picture::parse(text).is_err(), "{text}");
        }
        let picture = Picture::parse("0,0,2,2=black\n  48,2,2,2=1,2,3").unwrap();
        assert!(picture.fits(50, 4));
        assert!(!picture.fits(49, 4));
        assert!(!picture.fits(50, 3));
        assert!(!Picture::parse("4294967294,0,4,2=black").unwrap().fits(50, 4));
    }

    #[test]
    fn the_pictures_follow_one_after_the_other() {
        let pictures = ["0,0,2,2=1,1,1", "0,0,2,2=2,2,2"].map(|text| Picture::parse(text).unwrap());
        let mut sequence = Sequence::new(&pictures);
        let mut add = |value: u32| {
            let result = sequence.add(|picture| picture.find_error(|_| value | value << 10 | value << 20, 48, 0));
            (result.is_ok(), sequence.begun, sequence.count)
        };
        assert_eq!(add(2), (false, 0, 0));
        assert_eq!(add(1), (true, 1, 1));
        assert_eq!(add(1), (true, 1, 2));
        assert_eq!(add(3), (false, 1, 2));
        assert_eq!(add(2), (true, 2, 1));
        assert_eq!(add(2), (true, 2, 2));
        assert_eq!(add(1), (false, 2, 2));
    }
}
