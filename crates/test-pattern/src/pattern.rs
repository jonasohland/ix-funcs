use ix_core::Grain;

use crate::Result;

/// A v210 word has three 10-bit samples. The upper two bits are zero.
const SAMPLE_BITS: u32 = 0x3fff_ffff;

/// Y, Cb and Cr.
pub const BLACK: [u32; 3] = [64, 512, 512];

/// The content of a word depends on its position and on the index of the grain.
#[derive(Clone, Copy, PartialEq)]
pub enum Pattern {
    /// Uses all code values.
    Bits,
    Inverted,
    /// The RGB values are between 0 and 1.
    Colors,
    /// The words of a group of six pixels with the same color.
    Flat([u32; 4]),
}

impl Pattern {
    pub const BLACK: Self = Self::flat(BLACK);

    pub const fn flat([y, cb, cr]: [u32; 3]) -> Self {
        Self::Flat([word([cb, y, cr]), word([y, cb, y]), word([cr, y, cb]), word([y, cr, y])])
    }

    pub fn parse(color: &str) -> Result<Self> {
        match color {
            "bits" => Ok(Self::Bits),
            _ => Ok(Self::flat(parse_color(color)?)),
        }
    }

    pub fn word(self, index: u64, position: usize) -> u32 {
        let bits = (index as u32).wrapping_mul(2_654_435_761).wrapping_add((position as u32).wrapping_mul(40_503))
            & SAMPLE_BITS;
        match self {
            Self::Bits => bits,
            Self::Inverted => bits ^ SAMPLE_BITS,
            Self::Colors => {
                let luma = |sample: u32| 400 + (sample >> 3);
                let chroma = |sample: u32| 480 + (sample >> 4);
                let [a, b, c] = [bits & 0x3ff, bits >> 10 & 0x3ff, bits >> 20];
                // The words of a group begin with Cb, Y, Cr and Y.
                if position.is_multiple_of(2) {
                    word([chroma(a), luma(b), chroma(c)])
                } else {
                    word([luma(a), chroma(b), luma(c)])
                }
            }
            Self::Flat(words) => words[position % 4],
        }
    }

    pub fn matches(self, grain: &Grain) -> bool {
        let data = grain.data.cast::<u32>().cast_const();
        let count = words(grain);
        count > 0 && (0..count).all(|position| unsafe { data.add(position).read() } == self.word(grain.index, position))
    }
}

/// Reads `<Y>,<Cb>,<Cr>` or `black`.
pub fn parse_color(color: &str) -> Result<[u32; 3]> {
    if color == "black" {
        return Ok(BLACK);
    }
    let samples = parse_numbers(color)?;
    if samples.iter().any(|sample| *sample > 1023) {
        return Err("a sample is above 1023".into());
    }
    Ok(samples)
}

/// Reads numbers with commas between them.
pub fn parse_numbers<const N: usize>(text: &str) -> Result<[u32; N]> {
    let numbers = text.split(',').map(str::parse).collect::<std::result::Result<Vec<u32>, _>>()?;
    numbers.try_into().map_err(|_| format!("{text} does not have {N} numbers").into())
}

const fn word([a, b, c]: [u32; 3]) -> u32 {
    a | b << 10 | c << 20
}

pub fn words(grain: &Grain) -> usize {
    grain.size / size_of::<u32>()
}

/// Copies blocks, because 16 processes that wrote single words of 2160p grains made the copies of the media
/// functions to the GPU 25 % slower.
pub fn fill(grain: &Grain, pattern: Pattern) {
    const BLOCK: usize = 1024;
    let mut block = [0; BLOCK];
    let count = words(grain);
    for start in (0..count).step_by(BLOCK) {
        if start == 0 || !matches!(pattern, Pattern::Flat(_)) {
            for (offset, word) in block.iter_mut().enumerate() {
                *word = pattern.word(grain.index, start + offset);
            }
        }
        let size = BLOCK.min(count - start);
        unsafe { grain.data.cast::<u32>().add(start).copy_from_nonoverlapping(block.as_ptr(), size) };
    }
}

/// The color of the first pixel.
fn first_color(grain: &Grain) -> [u32; 3] {
    let word = unsafe { grain.data.cast::<u32>().read() };
    [word >> 10 & 0x3ff, word & 0x3ff, word >> 20 & 0x3ff]
}

pub fn single_color(grain: &Grain) -> Option<[u32; 3]> {
    let color = first_color(grain);
    Pattern::flat(color).matches(grain).then_some(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_colors() {
        assert_eq!(parse_color("200,400,1023").unwrap(), [200, 400, 1023]);
        assert_eq!(parse_color("black").unwrap(), BLACK);
        for text in ["", "1,2", "1,2,3,4", "1,2,1024", "1,2,x", "-1,2,3"] {
            assert!(parse_color(text).is_err(), "{text}");
        }
    }
}
