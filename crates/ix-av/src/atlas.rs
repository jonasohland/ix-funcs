//! The glyphs of `Fonts` in one block of memory, for processors in C++.

use ix_core::{AssetBuffer, Raw};

use crate::{
    FontError, Fonts, Glyph,
    proto::native::{ix_av_character, ix_av_glyph, ix_av_glyph_atlas},
};

/// The maximum number of bytes of an atlas.
const MAX_ATLAS_SIZE: usize = 16 << 20;

/// Draws the glyphs like `Fonts::new` and writes them in the layout of `proto/ix/av/v1/glyph_atlas.proto`.
/// The result is for `Setup::asset_converted`. The sizes in the atlas have the order of `sizes`.
pub fn glyph_atlas(
    files: impl IntoIterator<Item = Vec<u8>>,
    sizes: &[u32],
) -> Result<Raw<ix_av_glyph_atlas>, FontError> {
    write(&Fonts::with_max_pixels(files, sizes, MAX_ATLAS_SIZE)?)
}

fn write(fonts: &Fonts) -> Result<Raw<ix_av_glyph_atlas>, FontError> {
    let line_heights: Vec<i32> = fonts.sizes.iter().map(|size| size.line_height).collect();
    let mut characters: Vec<_> = fonts
        .positions
        .iter()
        .map(|(character, glyph)| ix_av_character { code_point: u32::from(*character), glyph: *glyph as u32 })
        .collect();
    characters.sort_unstable_by_key(|character| character.code_point);
    let glyphs: Vec<_> = fonts.sizes.iter().flat_map(|size| &size.glyphs).map(native_glyph).collect();

    let parts = unsafe { [bytes(&line_heights), bytes(&characters), bytes(&glyphs), &fonts.coverage] };
    if parts.iter().map(|part| part.len()).sum::<usize>() > MAX_ATLAS_SIZE {
        return Err(FontError::AtlasTooLarge { max_bytes: MAX_ATLAS_SIZE });
    }
    let mut end = 0;
    let [_, characters_offset, glyphs_offset, coverage_offset] = parts.map(|part| {
        let start = end;
        end += part.len() as u32;
        start
    });
    let info = ix_av_glyph_atlas {
        size_count: fonts.sizes.len() as u32,
        character_count: characters.len() as u32,
        glyph_count: fonts.sizes.first().map_or(0, |size| size.glyphs.len() as u32),
        characters_offset,
        glyphs_offset,
        coverage_offset,
        coverage_size: fonts.coverage.len() as u32,
    };
    Ok(Raw::new(info, AssetBuffer::from(parts.concat().as_slice())))
}

fn native_glyph(glyph: &Glyph) -> ix_av_glyph {
    ix_av_glyph {
        advance: glyph.advance,
        left: glyph.left,
        top: glyph.top,
        width: glyph.width as u32,
        height: glyph.height as u32,
        offset: glyph.offset as u32,
    }
}

/// # Safety
///
/// `T` must not have padding.
unsafe fn bytes<T>(values: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast(), size_of_val(values)) }
}

#[cfg(test)]
mod tests {
    use ix_proto::InvalidField;
    use ix_testing::font::{Rect, font};

    use super::*;

    const WIDE: Rect = Rect { advance: 16, left: 2, bottom: -2, width: 8, height: 10 };
    const TALL: Rect = Rect { advance: 8, left: 0, bottom: 0, width: 4, height: 12 };
    /// The number of bytes of this glyph is the maximum size of an atlas if the font has the size 4096.
    const LARGEST: Rect = Rect { advance: 16, left: 0, bottom: 0, width: 16, height: 16 };

    #[test]
    fn has_all_parts_without_gaps() {
        let atlas = glyph_atlas([font(&[('b', WIDE)]), font(&[('a', TALL), ('b', TALL)])], &[16, 32]).unwrap();
        let info = &atlas.info;
        assert_eq!((info.size_count, info.character_count, info.glyph_count), (2, 2, 3));
        assert_eq!((info.characters_offset, info.glyphs_offset), (8, 8 + 2 * 8));
        assert_eq!(info.coverage_offset, info.glyphs_offset + 2 * 3 * 24);
        assert_eq!(info.coverage_size, (8 * 10 + 4 * 12) * (1 + 4));
        assert_eq!(atlas.data().len() as u32, info.coverage_offset + info.coverage_size);

        let words: Vec<u32> = atlas.data()[..info.glyphs_offset as usize]
            .as_chunks()
            .0
            .iter()
            .map(|word| u32::from_ne_bytes(*word))
            .collect();
        assert_eq!(words, [16, 32, 'a'.into(), 2, 'b'.into(), 1]);
        assert!(atlas.data()[info.coverage_offset as usize..].iter().all(|pixel| *pixel == 255));
    }

    #[test]
    fn rejects_an_atlas_that_is_too_large() {
        let error = |glyph, size| glyph_atlas([font(&[('a', glyph)])], &[size]).err();
        assert_eq!(error(WIDE, 8192), Some(FontError::TooLarge(MAX_ATLAS_SIZE)));
        // The coverage alone is not too large.
        assert_eq!(error(LARGEST, 4096), Some(FontError::AtlasTooLarge { max_bytes: MAX_ATLAS_SIZE }));
        assert_eq!(
            InvalidField::from(FontError::AtlasTooLarge { max_bytes: MAX_ATLAS_SIZE }).to_string(),
            "files: the glyph atlas has more than 16777216 bytes"
        );
    }
}
