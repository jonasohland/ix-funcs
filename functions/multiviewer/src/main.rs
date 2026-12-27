//! Shows up to 16 v210 flows with labels and tally in one output on the GPU.

#[cfg(test)]
mod tests;

use std::process::ExitCode;

use ix_av::{glyph_atlas, proto::native::ix_av_glyph_atlas};
use ix_control::v1::Bundle;
use ix_core::{
    Assets, Inputs, Loop, MediaFunction, Need, Raw, Result, Setup, Tables, Tick,
    native::Native,
    video::{Accepts, Location, VideoLayout, check_format},
};
use ix_processor::ffi;
use ix_proto::{InvalidField, v1::native::IX_PIXEL_V210};
use prost::Message;
use proto::native::{
    ix_multiviewer_background, ix_multiviewer_config, ix_multiviewer_params, ix_multiviewer_rect, ix_multiviewer_tile,
};

mod proto {
    include!(concat!(env!("OUT_DIR"), "/ix.multiviewer.v1.rs"));
}

unsafe extern "C" {
    fn ix_multiviewer() -> *const ffi::ix_processor_type;
}

/// The inputs `input_1` and so on, and the rows of the table `sources`.
const SOURCE_COUNT: u32 = 16;
const MAX_FONT_SIZE: usize = 64 << 20;

fn tiles(params: &ix_multiviewer_params) -> &[ix_multiviewer_tile] {
    &params.tiles[..params.tiles_count as usize]
}

/// `number` is the one in the name of the input.
fn is_used(number: u32, params: &ix_multiviewer_params) -> bool {
    tiles(params).iter().any(|tile| tile.input == number)
}

/// The sum of two fractions such as 0.7 and 0.3 can be slightly above 1.
fn check_rect(rect: &ix_multiviewer_rect) -> Result<(), InvalidField> {
    const TOLERANCE: f64 = 1e-6;
    for (name, start, length) in [("width", rect.x, rect.width), ("height", rect.y, rect.height)] {
        if f64::from(start) + f64::from(length) > 1.0 + TOLERANCE {
            return Err(InvalidField::new(name, "the rectangle is not inside of the picture"));
        }
    }
    Ok(())
}

fn check_tile(tile: &ix_multiviewer_tile, size_count: u32) -> Result<(), InvalidField> {
    check_rect(&tile.area).map_err(|error| error.within("area"))?;
    check_rect(&tile.crop).map_err(|error| error.within("crop"))?;
    if !tile.border.thickness.is_multiple_of(2) {
        return Err(InvalidField::new("border.thickness", "is not even"));
    }
    if tile.label.size_index >= size_count {
        return Err(InvalidField::new("label.size_index", format!("the config has {size_count} font sizes")));
    }
    Ok(())
}

/// The files of the bundle are fonts.
fn load_font(data: &[u8], sizes: &[u32]) -> Result<Raw<ix_av_glyph_atlas>, InvalidField> {
    let bundle = Bundle::decode(data).map_err(|error| InvalidField::new("data", error.to_string()))?;
    Ok(glyph_atlas(bundle.files.into_iter().map(|file| file.data), sizes)?)
}

/// The number of bytes of the background.
fn background_size(background: &ix_multiviewer_background, output: &VideoLayout) -> Result<u64, InvalidField> {
    for (name, value, expected) in
        [("width", background.width, output.width), ("height", background.height, output.height)]
    {
        if value != expected {
            return Err(InvalidField::new(name, format!("{value} is different from the output with {expected}")));
        }
    }
    Ok(output.size() as u64)
}

struct Multiviewer;

impl MediaFunction for Multiviewer {
    const NAME: &str = env!("CARGO_PKG_NAME");
    const VERSION: &str = env!("CARGO_PKG_VERSION");
    type Config = proto::Config;
    type Params = proto::Params;

    fn check(config: &ix_multiviewer_config) -> Result<(), InvalidField> {
        check_format(&config.format, "format")?;
        if !config.format.width.is_multiple_of(2) {
            return Err(InvalidField::new("format.width", "is not even"));
        }
        if config.font_sizes_count == 0 {
            return Err(InvalidField::new("font_sizes", "is empty"));
        }
        Ok(())
    }

    fn check_params(config: &ix_multiviewer_config, params: &ix_multiviewer_params) -> Result<(), InvalidField> {
        for (index, tile) in tiles(params).iter().enumerate() {
            check_tile(tile, config.font_sizes_count).map_err(|error| error.within(&format!("tiles[{index}]")))?;
        }
        Ok(())
    }

    fn setup(config: &ix_multiviewer_config, setup: &mut Setup<ix_multiviewer_params>) -> Result<()> {
        let accepts = Accepts::UpTo {
            pixels: vec![IX_PIXEL_V210],
            width: config.max_input.width,
            height: config.max_input.height,
        };
        let mut inputs = Vec::with_capacity(SOURCE_COUNT as usize);
        for number in 1..=SOURCE_COUNT {
            let name = format!("input_{number}");
            inputs.push(setup.video_input(&name, Location::Gpu, accepts.clone())?);
        }
        let output = setup.video_output("output", Location::Gpu, &config.format)?;

        let sources = setup.table::<proto::Source>("sources", SOURCE_COUNT, |_| Ok(()))?;
        let sizes = config.font_sizes[..config.font_sizes_count as usize].to_vec();
        let font = setup.asset_converted("font", MAX_FONT_SIZE, Need::Required, move |data| load_font(data, &sizes))?;
        let layout = VideoLayout::new(&config.format)?;
        let background = setup.asset::<proto::Background>(
            "background",
            Location::Host,
            layout.size(),
            Need::Optional,
            move |background| background_size(background, &layout),
        )?;

        let process = unsafe { Native::new(&*ix_multiviewer(), config, setup.gpu()?) }?;
        let ids = inputs.clone();
        let prepare = move |_: Tick, params: &ix_multiviewer_params, _: &Tables, _: &Assets, inputs: &mut Inputs| {
            for (number, id) in (1..).zip(&ids) {
                if !is_used(number, params) {
                    inputs.skip(*id);
                }
            }
        };
        // The processor shows that a source is lost on top of its last picture, so this must not become black.
        setup.adaptive(
            config.format.rate,
            u32::MAX,
            Loop {
                inputs,
                outputs: vec![output],
                tables: vec![sources.id()],
                assets: vec![font.id(), background.id()],
                prepare,
                process,
            },
        )
    }
}

fn main() -> ExitCode {
    ix_management::run::<Multiviewer>()
}
