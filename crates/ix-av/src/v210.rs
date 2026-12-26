//! The memory format of v210. `v210.hpp` in `native/av` has the same functions.

/// v210 stores six pixels in four words. Each word has three 10-bit samples.
pub const PIXELS: usize = 6;
pub const WORDS: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Group {
    pub y: [u32; PIXELS],
    /// At the position of the pixels 0, 2 and 4.
    pub cb: [u32; PIXELS / 2],
    pub cr: [u32; PIXELS / 2],
}

impl Group {
    pub fn unpack(words: [u32; WORDS]) -> Self {
        let sample = |word: usize, position: u32| words[word] >> (10 * position) & 0x3ff;
        Self {
            y: [sample(0, 1), sample(1, 0), sample(1, 2), sample(2, 1), sample(3, 0), sample(3, 2)],
            cb: [sample(0, 0), sample(1, 1), sample(2, 2)],
            cr: [sample(0, 2), sample(2, 0), sample(3, 1)],
        }
    }

    /// The samples must not be above 1023.
    pub fn pack(&self) -> [u32; WORDS] {
        let Self { y, cb, cr } = self;
        let word = |a: u32, b: u32, c: u32| a | b << 10 | c << 20;
        [word(cb[0], y[0], cr[0]), word(y[1], cb[1], y[2]), word(cr[1], y[3], cb[2]), word(y[4], cr[2], y[5])]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_in_both_directions() {
        let word = |a: u32| a | (a + 1) << 10 | (a + 2) << 20;
        let words = [1, 4, 7, 10].map(word);
        let group = Group::unpack(words);
        assert_eq!(group, Group { y: [2, 4, 6, 8, 10, 12], cb: [1, 5, 9], cr: [3, 7, 11] });
        assert_eq!(group.pack(), words);
    }
}
