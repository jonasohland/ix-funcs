//! Applies a 3D LUT to a v210 flow.

use std::process::ExitCode;

use ix_core::{
    Loop, MediaFunction, Need, Result, Setup,
    native::Native,
    video::{Accepts, Location, check_format, same_rate},
};
use ix_processor::ffi;
use ix_proto::InvalidField;
use proto::native::{ix_video_lut_config, ix_video_lut_lut, ix_video_lut_params};

mod proto {
    include!(concat!(env!("OUT_DIR"), "/ix.video_lut.v1.rs"));
}

unsafe extern "C" {
    fn ix_video_lut() -> *const ffi::ix_processor_type;
}

/// The maximum in the message `Lut`.
const MAX_LUT: ix_video_lut_lut = ix_video_lut_lut { size: 65 };

/// The number of bytes of a LUT.
fn lut_bytes(lut: &ix_video_lut_lut) -> u64 {
    u64::from(lut.size).pow(3) * size_of::<[f32; 4]>() as u64
}

struct VideoLut;

impl MediaFunction for VideoLut {
    const NAME: &str = env!("CARGO_PKG_NAME");
    const VERSION: &str = env!("CARGO_PKG_VERSION");
    type Config = proto::Config;
    type Params = proto::Params;

    fn check(config: &ix_video_lut_config) -> Result<(), InvalidField> {
        let ix_video_lut_config { input, output } = config;
        check_format(input, "input")?;
        check_format(output, "output")?;
        let fields = [
            ("pixel", input.pixel == output.pixel),
            ("width", input.width == output.width),
            ("height", input.height == output.height),
            ("rate", same_rate(input.rate, output.rate)),
        ];
        match fields.iter().find(|(_, is_same)| !is_same) {
            Some((name, _)) => Err(InvalidField::new(format!("output.{name}"), "is different from the input")),
            None => Ok(()),
        }
    }

    fn setup(config: &ix_video_lut_config, setup: &mut Setup<ix_video_lut_params>) -> Result<()> {
        let input = setup.video_input("input", Location::Gpu, Accepts::Only(config.input))?;
        let output = setup.video_output("output", Location::Gpu, &config.output)?;
        let max_size = lut_bytes(&MAX_LUT) as usize;
        let a =
            setup.asset::<proto::Lut>("lut_a", Location::Host, max_size, Need::Required, |lut| Ok(lut_bytes(lut)))?;
        let b =
            setup.asset::<proto::Lut>("lut_b", Location::Host, max_size, Need::Optional, |lut| Ok(lut_bytes(lut)))?;
        let process = unsafe { Native::new(&*ix_video_lut(), config, setup.gpu()?) }?;
        setup.follow(
            input,
            Loop {
                inputs: vec![input],
                outputs: vec![output],
                tables: vec![],
                assets: vec![a.id(), b.id()],
                prepare: |_, _: &_, _: &_, _: &_| (),
                process,
            },
        )
    }
}

fn main() -> ExitCode {
    ix_management::run::<VideoLut>()
}

#[cfg(test)]
mod tests {
    use ix_proto::{
        ToNative,
        v1::{Colorspace, Pixel, Rational, Transfer, VideoFormat},
    };

    use super::*;

    fn format() -> VideoFormat {
        VideoFormat {
            pixel: Some(Pixel::V210.into()),
            width: Some(1920),
            height: Some(1080),
            rate: Some(Rational { numerator: Some(50), denominator: Some(1) }),
            ..VideoFormat::default()
        }
    }

    fn check(input: VideoFormat, output: VideoFormat) -> Result<(), String> {
        let config = proto::Config { input: Some(input), output: Some(output) }.to_native().unwrap();
        VideoLut::check(&config).map_err(|error| error.path)
    }

    #[test]
    fn only_the_color_can_be_different() {
        let hlg = VideoFormat {
            colorspace: Some(Colorspace::Bt2100.into()),
            transfer: Some(Transfer::Hlg.into()),
            rate: Some(Rational { numerator: Some(100), denominator: Some(2) }),
            ..format()
        };
        assert_eq!(check(hlg, format()), Ok(()));
        assert_eq!(check(format(), VideoFormat { width: Some(1280), ..format() }), Err("output.width".into()));
        let rate = Some(Rational { numerator: Some(25), denominator: Some(1) });
        assert_eq!(check(format(), VideoFormat { rate, ..format() }), Err("output.rate".into()));
    }

    #[test]
    fn the_maximum_size_is_the_limit_in_the_message() {
        let convert = |size| proto::Lut { size: Some(size) }.to_native();
        assert_eq!(lut_bytes(&convert(MAX_LUT.size).unwrap()), 65 * 65 * 65 * 16);
        assert!(convert(MAX_LUT.size + 1).is_err());
    }
}
