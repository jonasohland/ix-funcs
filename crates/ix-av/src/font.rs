//! The glyphs of all characters in all sizes, which are drawn when the font is loaded.

use std::collections::HashMap;

use ab_glyph::{Font, FontVec, GlyphId, PxScale, ScaleFont};
use ix_proto::InvalidField;

use crate::atlas::MAX_ATLAS_SIZE;

/// The maximum number of pixels of all glyphs.
const MAX_PIXELS: usize = 256 << 20;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FontError {
    #[error("there is no font")]
    Empty,
    /// The position of the wrong file.
    #[error("the file {0} is not a TrueType or OpenType font")]
    Format(usize),
    /// The maximum number of pixels.
    #[error("the glyphs have more than {0} pixels in all sizes")]
    TooLarge(usize),
    #[error("the glyph atlas has more than {MAX_ATLAS_SIZE} bytes")]
    AtlasTooLarge,
}

/// The paths are those of an `ix.control.v1.Bundle` with the files.
impl From<FontError> for InvalidField {
    fn from(error: FontError) -> Self {
        match error {
            FontError::Format(index) => Self::new(format!("files[{index}].data"), "is not a TrueType or OpenType font"),
            error => Self::new("files", error.to_string()),
        }
    }
}

pub struct Fonts {
    /// The positions of the characters in `FontSize::glyphs`. 0 is the glyph for all other characters.
    pub(crate) positions: HashMap<char, usize>,
    pub(crate) sizes: Vec<FontSize>,
    /// One byte for each pixel of the glyphs. 255 is a pixel that is completely covered.
    pub(crate) coverage: Vec<u8>,
}

pub struct FontSize {
    pub line_height: i32,
    pub(crate) glyphs: Vec<Glyph>,
}

#[derive(Clone, Copy, Default)]
pub struct Glyph {
    /// The distance to the next glyph.
    pub advance: f32,
    /// The position of the upper left pixel, relative to the start of the glyph on the baseline.
    pub left: i32,
    pub top: i32,
    pub width: usize,
    pub height: usize,
    /// The position of the first pixel in `Fonts::coverage`.
    pub(crate) offset: usize,
}

impl Fonts {
    /// A character is drawn with the first font that has it. The first font also has the glyph for
    /// unknown characters and the distance between two lines. A size is that of the em square in pixels.
    pub fn new(files: impl IntoIterator<Item = Vec<u8>>, sizes: &[u32]) -> Result<Self, FontError> {
        Self::with_max_pixels(files, sizes, MAX_PIXELS)
    }

    pub(crate) fn with_max_pixels(
        files: impl IntoIterator<Item = Vec<u8>>,
        sizes: &[u32],
        max_pixels: usize,
    ) -> Result<Self, FontError> {
        let mut fonts = Vec::new();
        for (index, data) in files.into_iter().enumerate() {
            let font = FontVec::try_from_vec(data).ok().filter(|font| font.units_per_em().is_some());
            fonts.push(font.ok_or(FontError::Format(index))?);
        }
        let first = fonts.first().ok_or(FontError::Empty)?;

        let mut glyphs = vec![(first, GlyphId(0))];
        let mut positions = HashMap::new();
        for font in &fonts {
            let mut known = HashMap::new();
            for (id, character) in font.codepoint_ids().filter(|(id, _)| id.0 != 0) {
                positions.entry(character).or_insert_with(|| {
                    *known.entry(id).or_insert_with(|| {
                        glyphs.push((font, id));
                        glyphs.len() - 1
                    })
                });
            }
        }

        let mut coverage = Vec::new();
        let mut drawn = Vec::with_capacity(sizes.len());
        for &size in sizes {
            let font = first.as_scaled(scale(first, size));
            drawn.push(FontSize {
                line_height: (font.height() + font.line_gap()).round() as i32,
                glyphs: glyphs
                    .iter()
                    .map(|(font, id)| draw(font, *id, size, max_pixels, &mut coverage))
                    .collect::<Result<_, _>>()?,
            });
        }
        Ok(Self { positions, sizes: drawn, coverage })
    }

    /// `index` is the position in the sizes that `new` got.
    pub fn size(&self, index: u32) -> &FontSize {
        &self.sizes[index as usize]
    }

    pub fn glyph(&self, size: &FontSize, character: char) -> Glyph {
        size.glyphs[self.positions.get(&character).copied().unwrap_or(0)]
    }

    /// The pixels of one row of the glyph.
    pub fn row(&self, glyph: &Glyph, row: usize) -> &[u8] {
        &self.coverage[glyph.offset + row * glyph.width..][..glyph.width]
    }
}

/// `ab_glyph` scales a font by its height, and the size is that of the em square.
fn scale(font: &FontVec, size: u32) -> PxScale {
    let units_per_em = font.units_per_em().expect("was checked when the font was loaded");
    PxScale::from(size as f32 * font.height_unscaled() / units_per_em)
}

fn draw(font: &FontVec, id: GlyphId, size: u32, max_pixels: usize, coverage: &mut Vec<u8>) -> Result<Glyph, FontError> {
    let scale = scale(font, size);
    let advance = font.as_scaled(scale).h_advance(id);
    // A space has no outline.
    let Some(outline) = font.outline_glyph(id.with_scale(scale)) else {
        return Ok(Glyph { advance, ..Glyph::default() });
    };
    let bounds = outline.px_bounds();
    let (width, height) = (bounds.width() as usize, bounds.height() as usize);
    let offset = coverage.len();
    if width.saturating_mul(height) > max_pixels - offset {
        return Err(FontError::TooLarge(max_pixels));
    }
    coverage.resize(offset + width * height, 0);
    let pixels = &mut coverage[offset..];
    outline.draw(|x, y, covered| pixels[y as usize * width + x as usize] = (covered.min(1.0) * 255.0).round() as u8);
    Ok(Glyph { advance, left: bounds.min.x as i32, top: bounds.min.y as i32, width, height, offset })
}

#[cfg(test)]
mod tests {
    use ix_testing::font::{Rect, font};

    use super::*;

    const WIDE: Rect = Rect { advance: 16, left: 2, bottom: -2, width: 8, height: 10 };
    const TALL: Rect = Rect { advance: 8, left: 0, bottom: 0, width: 4, height: 12 };

    #[test]
    fn draws_the_glyphs_in_all_sizes() {
        let fonts = Fonts::new([font(&[('a', WIDE)]), font(&[('a', TALL), ('b', TALL)])], &[16, 32]).unwrap();
        for (index, factor) in [(0, 1), (1, 2)] {
            let size = fonts.size(index);
            assert_eq!(size.line_height, 16 * factor);
            // The first font has the character.
            let a = fonts.glyph(size, 'a');
            assert_eq!((a.advance, a.left, a.top), (16.0 * factor as f32, 2 * factor, -8 * factor));
            assert_eq!((a.width, a.height), (8 * factor as usize, 10 * factor as usize));
            assert!((0..a.height).all(|row| fonts.row(&a, row).iter().all(|pixel| *pixel == 255)));
            assert_eq!(fonts.glyph(size, 'b').width, 4 * factor as usize);
            assert_eq!(fonts.glyph(size, '?').width, 0);
        }
    }

    #[test]
    fn rejects_wrong_fonts() {
        let error = |files: &[Vec<u8>]| Fonts::new(files.to_vec(), &[16]).err();
        assert_eq!(error(&[]), Some(FontError::Empty));
        assert_eq!(error(&[font(&[('a', WIDE)]), b"text".to_vec()]), Some(FontError::Format(1)));
    }
}
