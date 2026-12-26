//! Draws text fields and subtitles into a v210 flow on the CPU.

mod content;
mod draw;
#[cfg(test)]
mod tests;

use std::process::ExitCode;

use ix_av::{FontError, Fonts};
use ix_control::v1::Bundle;
use ix_core::{
    Loop, MediaFunction, Need, Result, Setup,
    video::{Accepts, Location, check_format},
};
use ix_proto::InvalidField;
use prost::Message;
use proto::native::{ix_video_text_config, ix_video_text_params};

use crate::{content::Content, draw::DrawText};

mod proto {
    include!(concat!(env!("OUT_DIR"), "/ix.video_text.v1.rs"));
}

const MAX_FONT_SIZE: usize = 64 << 20;
const MAX_CUES_SIZE: usize = 1 << 20;

struct VideoText;

fn check_size_index(index: u32, count: u32, path: &str) -> Result<(), InvalidField> {
    if index < count {
        return Ok(());
    }
    Err(InvalidField::new(path, format!("the config has {count} font sizes")))
}

/// The files of the bundle are fonts.
fn load_fonts(data: &[u8], sizes: &[u32]) -> Result<Fonts, InvalidField> {
    let bundle = Bundle::decode(data).map_err(|error| InvalidField::new("data", error.to_string()))?;
    Fonts::new(bundle.files.into_iter().map(|file| file.data), sizes).map_err(|error| match error {
        FontError::Format(index) => {
            InvalidField::new(format!("files[{index}].data"), "is not a TrueType or OpenType font")
        }
        error => InvalidField::new("files", error.to_string()),
    })
}

impl MediaFunction for VideoText {
    const NAME: &str = env!("CARGO_PKG_NAME");
    const VERSION: &str = env!("CARGO_PKG_VERSION");
    type Config = proto::Config;
    type Params = proto::Params;

    fn check(config: &ix_video_text_config) -> Result<(), InvalidField> {
        check_format(&config.format, "format")?;
        if config.font_sizes_count == 0 {
            return Err(InvalidField::new("font_sizes", "is empty"));
        }
        Ok(())
    }

    fn check_params(config: &ix_video_text_config, params: &ix_video_text_params) -> Result<(), InvalidField> {
        check_size_index(params.cues.size_index, config.font_sizes_count, "cues.size_index")
    }

    fn setup(config: &ix_video_text_config, setup: &mut Setup<ix_video_text_params>) -> Result<()> {
        let input = setup.video_input("input", Location::Host, Accepts::Only(config.format))?;
        let output = setup.video_output("output", Location::Host, &config.format)?;

        let size_count = config.font_sizes_count;
        let fields = setup.table::<proto::Field>("fields", config.field_count, move |field| {
            check_size_index(field.size_index, size_count, "size_index")
        })?;
        let sizes = config.font_sizes[..size_count as usize].to_vec();
        let font = setup.asset_object("font", MAX_FONT_SIZE, Need::Required, move |data| load_fonts(data, &sizes))?;
        let cues =
            setup.asset_message::<proto::CueSheet>("cues", MAX_CUES_SIZE, Need::Optional, content::check_cues)?;

        setup.follow(
            input,
            Loop {
                inputs: vec![input],
                outputs: vec![output],
                tables: vec![fields.id()],
                assets: vec![font.id(), cues.id()],
                prepare: move |tick, params: &_, _: &_, assets: &_| Content::new(tick, params, assets, cues),
                process: DrawText::new(&config.format, fields, font, cues)?,
            },
        )
    }
}

fn main() -> ExitCode {
    ix_management::run::<VideoText>()
}
