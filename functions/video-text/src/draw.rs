//! The processor.

use std::ffi::{CStr, c_char};

use ix_core::{
    Asset, Result, Table,
    processor::{Info, Processor},
    video::{Frame, VideoFormat},
};

use crate::{
    content::{Content, all},
    font::{Fonts, Glyph},
    picture::{ColorCoding, Ink, Mask},
    proto::native::{
        IX_VIDEO_TEXT_ALIGN_CENTER, IX_VIDEO_TEXT_ALIGN_LEFT, IX_VIDEO_TEXT_SOURCE_CLOCK, ix_video_text_cue_sheet,
        ix_video_text_field, ix_video_text_params,
    },
};

/// The maximum length of a text in the messages. A line cannot have more glyphs.
const MAX_GLYPHS: usize = 255;

pub struct DrawText {
    fields: Table<ix_video_text_field>,
    font: Asset<Fonts>,
    cues: Asset<ix_video_text_cue_sheet>,
    coding: ColorCoding,
    mask: Mask,
    /// The glyphs of the current line with their horizontal positions. Has memory for the longest line.
    line: Vec<(i32, Glyph)>,
}

struct Style {
    align: u32,
    size_index: u32,
    ink: Ink,
}

impl DrawText {
    pub fn new(
        format: &VideoFormat,
        fields: Table<ix_video_text_field>,
        font: Asset<Fonts>,
        cues: Asset<ix_video_text_cue_sheet>,
    ) -> Self {
        Self {
            fields,
            font,
            cues,
            coding: ColorCoding::new(format),
            mask: Mask::new(format.width),
            line: Vec::with_capacity(MAX_GLYPHS),
        }
    }

    /// `y` is the baseline of the first line.
    fn draw(&mut self, frame: &Frame, fonts: &Fonts, text: &str, x: i32, y: i32, style: &Style) {
        let line_height = fonts.size(style.size_index).line_height;
        for (text, number) in text.lines().zip(0..) {
            self.draw_line(frame, fonts, text, x, y + number * line_height, style);
        }
    }

    fn draw_line(&mut self, frame: &Frame, fonts: &Fonts, text: &str, x: i32, baseline: i32, style: &Style) {
        let size = fonts.size(style.size_index);
        let glyphs = || text.chars().map(|character| fonts.glyph(size, character));
        let width: f32 = glyphs().map(|glyph| glyph.advance).sum();
        let mut position = x as f32
            - match style.align {
                IX_VIDEO_TEXT_ALIGN_LEFT => 0.0,
                IX_VIDEO_TEXT_ALIGN_CENTER => width / 2.0,
                _ => width,
            };
        self.line.clear();
        for glyph in glyphs() {
            self.line.push((position.round() as i32 + glyph.left, glyph));
            position += glyph.advance;
        }

        let visible = || self.line.iter().filter(|(_, glyph)| glyph.width > 0);
        let left = visible().map(|(x, _)| *x).min().unwrap_or(0);
        let right = visible().map(|(x, glyph)| x + glyph.width as i32).max().unwrap_or(0);
        let top = visible().map(|(_, glyph)| baseline + glyph.top).min().unwrap_or(0);
        let bottom = visible().map(|(_, glyph)| baseline + glyph.top + glyph.height as i32).max().unwrap_or(0);
        for row in top.max(0)..bottom.min(frame.layout.height as i32) {
            for (x, glyph) in &self.line {
                let glyph_row = row - baseline - glyph.top;
                if (0..glyph.height as i32).contains(&glyph_row) {
                    self.mask.add(*x, fonts.row(glyph, glyph_row as usize));
                }
            }
            self.mask.blend(frame, row as usize, left, right, &style.ink);
        }
    }
}

impl Processor<ix_video_text_params, Content> for DrawText {
    fn process(&mut self, info: Info<ix_video_text_params, Content>) -> Result<()> {
        let ([input], [output]) = (info.inputs, info.outputs) else {
            unreachable!("the loop has one input and one output")
        };
        unsafe { output.planes[0].copy_from_nonoverlapping(input.planes[0], input.layout.size()) };
        if !info.params.visible {
            return Ok(());
        }
        let fonts = info.assets.get(self.font).expect("the font is required");

        for field in info.tables.rows(self.fields) {
            let text = match field.source {
                IX_VIDEO_TEXT_SOURCE_CLOCK => info.values.clock(),
                _ => text(&field.text),
            };
            let style = Style { align: field.align, size_index: field.size_index, ink: self.coding.ink(&field.color) };
            self.draw(output, fonts, text, field.x, field.y, &style);
        }

        if let (Some(sheet), Some(cue)) = (info.assets.get(self.cues), info.values.cue) {
            let text = text(&all(sheet)[cue].text);
            let style = &info.params.cues;
            let last_line = text.lines().count().saturating_sub(1) as i32;
            let baseline = output.layout.height as i32
                - style.bottom as i32
                - last_line * fonts.size(style.size_index).line_height;
            let center = output.layout.width as i32 / 2;
            let style = Style {
                align: IX_VIDEO_TEXT_ALIGN_CENTER,
                size_index: style.size_index,
                ink: self.coding.ink(&style.color),
            };
            self.draw(output, fonts, text, center, baseline, &style);
        }
        Ok(())
    }
}

/// A string in a C struct, which was valid UTF-8 in its message.
fn text(string: &[c_char]) -> &str {
    unsafe { CStr::from_ptr(string.as_ptr()) }.to_str().unwrap_or_default()
}
