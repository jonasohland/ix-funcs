//! The processor.

use ix_av::{Align, ColorCoding, Fonts, TextPainter, TextStyle, copy};
use ix_core::{
    Asset, Result, Table,
    processor::{Info, Processor},
    video::VideoFormat,
};
use ix_proto::text;

use crate::{
    content::{Content, all},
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
    painter: TextPainter,
}

impl DrawText {
    pub fn new(
        format: &VideoFormat,
        fields: Table<ix_video_text_field>,
        font: Asset<Fonts>,
        cues: Asset<ix_video_text_cue_sheet>,
    ) -> Result<Self> {
        Ok(Self {
            fields,
            font,
            cues,
            coding: ColorCoding::new(format)?,
            painter: TextPainter::new(format.width, MAX_GLYPHS),
        })
    }
}

impl Processor<ix_video_text_params, Content> for DrawText {
    fn process(&mut self, info: Info<ix_video_text_params, Content>) -> Result<()> {
        let ([input], [output]) = (info.inputs, info.outputs) else {
            unreachable!("the loop has one input and one output")
        };
        let (input, output) = (input.video(), output.video());
        copy(input, output);
        if !info.params.visible {
            return Ok(());
        }
        let fonts = info.assets.get(self.font).expect("the font is required");

        for field in info.tables.rows(self.fields) {
            let text = match field.source {
                IX_VIDEO_TEXT_SOURCE_CLOCK => info.values.clock(),
                _ => text(&field.text),
            };
            let align = match field.align {
                IX_VIDEO_TEXT_ALIGN_LEFT => Align::Left,
                IX_VIDEO_TEXT_ALIGN_CENTER => Align::Center,
                _ => Align::Right,
            };
            let style = TextStyle { align, size_index: field.size_index, ink: self.coding.ink(&field.color) };
            self.painter.draw(output, fonts, text, field.x, field.y, &style);
        }

        if let (Some(sheet), Some(cue)) = (info.assets.get(self.cues), info.values.cue) {
            let text = text(&all(sheet)[cue].text);
            let style = &info.params.cues;
            let last_line = text.lines().count().saturating_sub(1) as i32;
            let baseline = output.layout.height as i32
                - style.bottom as i32
                - last_line * fonts.size(style.size_index).line_height;
            let center = output.layout.width as i32 / 2;
            let style =
                TextStyle { align: Align::Center, size_index: style.size_index, ink: self.coding.ink(&style.color) };
            self.painter.draw(output, fonts, text, center, baseline, &style);
        }
        Ok(())
    }
}
