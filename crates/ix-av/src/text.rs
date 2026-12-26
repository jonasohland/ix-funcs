use ix_core::video::Frame;

use crate::{Fonts, Glyph, Ink, Mask};

/// Which part of each line is at the horizontal position of the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug)]
pub struct TextStyle {
    pub align: Align,
    /// The position in the sizes of the fonts.
    pub size_index: u32,
    pub ink: Ink,
}

/// Draws text into v210 frames on the host. Each character has one glyph, without kerning.
pub struct TextPainter {
    mask: Mask,
    /// The glyphs of the current line with their horizontal positions.
    line: Vec<(i32, Glyph)>,
}

impl TextPainter {
    /// `width` is the width of the frames. Memory is only allocated later if a line has more than
    /// `max_glyphs` characters.
    pub fn new(width: u32, max_glyphs: usize) -> Self {
        Self { mask: Mask::new(width), line: Vec::with_capacity(max_glyphs) }
    }

    /// A line feed starts a new line. `y` is the baseline of the first line. Text outside of the
    /// picture is cut off.
    pub fn draw(&mut self, frame: &Frame, fonts: &Fonts, text: &str, x: i32, y: i32, style: &TextStyle) {
        let line_height = fonts.size(style.size_index).line_height;
        for (text, number) in text.lines().zip(0..) {
            self.draw_line(frame, fonts, text, x, y + number * line_height, style);
        }
    }

    fn draw_line(&mut self, frame: &Frame, fonts: &Fonts, text: &str, x: i32, baseline: i32, style: &TextStyle) {
        let size = fonts.size(style.size_index);
        let glyphs = || text.chars().map(|character| fonts.glyph(size, character));
        let width: f32 = glyphs().map(|glyph| glyph.advance).sum();
        let mut position = x as f32
            - match style.align {
                Align::Left => 0.0,
                Align::Center => width / 2.0,
                Align::Right => width,
            };
        self.line.clear();
        for glyph in glyphs() {
            self.line.push((position.round() as i32 + glyph.left, glyph));
            position += glyph.advance;
        }

        let visible = || self.line.iter().filter(|(_, glyph)| glyph.width > 0);
        let top = visible().map(|(_, glyph)| baseline + glyph.top).min().unwrap_or(0);
        let bottom = visible().map(|(_, glyph)| baseline + glyph.top + glyph.height as i32).max().unwrap_or(0);
        for row in top.max(0)..bottom.min(frame.layout.height as i32) {
            for (x, glyph) in &self.line {
                let glyph_row = row - baseline - glyph.top;
                if (0..glyph.height as i32).contains(&glyph_row) {
                    self.mask.add(*x, fonts.row(glyph, glyph_row as usize));
                }
            }
            self.mask.blend(frame, row as usize, &style.ink);
        }
    }
}
