//! Reads the glyph atlas of `ix-av` with the C++ code for processors.

use std::{ffi::c_void, mem::MaybeUninit};

use ix_av::{
    Fonts, glyph_atlas,
    proto::native::{ix_av_glyph, ix_av_glyph_atlas},
};
use ix_testing::font::{Rect, font};

#[link(name = "ix_test", kind = "static")]
#[link(name = "stdc++")]
unsafe extern "C" {
    fn ix_test_glyph(
        info: *const ix_av_glyph_atlas,
        data: *const c_void,
        data_size: usize,
        size: u32,
        character: u32,
        glyph: *mut ix_av_glyph,
        coverage: *mut *const u8,
        line_height: *mut i32,
    );
}

const A: Rect = Rect { advance: 11, left: 2, bottom: -2, width: 8, height: 10 };
const B: Rect = Rect { advance: 7, left: -1, bottom: 1, width: 5, height: 9 };
const SPACE: Rect = Rect { advance: 4, left: 0, bottom: 0, width: 0, height: 0 };

#[test]
fn cpp_reads_the_same_glyphs() {
    let files = [font(&[(' ', SPACE), ('b', B)]), font(&[('a', A), ('b', A), ('\u{1f600}', B)])];
    // The edges of the glyphs are between two pixels in the size 21.
    let sizes = [16, 21, 48];
    let fonts = Fonts::new(files.clone(), &sizes).unwrap();
    let atlas = glyph_atlas(files, &sizes).unwrap();
    assert_eq!(atlas.info.character_count, 4);

    for index in 0..sizes.len() as u32 {
        for character in [' ', 'a', 'b', '\u{1f600}', '?', '\0', char::MAX] {
            let mut glyph = MaybeUninit::uninit();
            let (mut coverage, mut line_height) = (std::ptr::null(), 0);
            let glyph = unsafe {
                ix_test_glyph(
                    &atlas.info,
                    atlas.data().as_ptr().cast(),
                    atlas.data().len(),
                    index,
                    character.into(),
                    glyph.as_mut_ptr(),
                    &mut coverage,
                    &mut line_height,
                );
                glyph.assume_init()
            };

            let size = fonts.size(index);
            let expected = fonts.glyph(size, character);
            assert_eq!(line_height, size.line_height);
            assert_eq!((glyph.advance, glyph.left, glyph.top), (expected.advance, expected.left, expected.top));
            let (width, height) = (glyph.width as usize, glyph.height as usize);
            assert_eq!((width, height), (expected.width, expected.height));
            assert_eq!(width == 0, [' ', '?', '\0', char::MAX].contains(&character));
            let pixels = unsafe { std::slice::from_raw_parts(coverage, width * height) };
            let rows: Vec<u8> = (0..height).flat_map(|row| fonts.row(&expected, row)).copied().collect();
            assert_eq!(pixels, rows);
        }
    }
}
