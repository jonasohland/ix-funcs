//! Scales a v210 flow to two other sizes on the CPU or the GPU.

#[cfg(test)]
mod tests;

use std::process::ExitCode;

use ix_core::{
    Loop, MediaFunction, Result, Setup,
    native::Native,
    video::{Accepts, Location, VideoFormat, check_format},
};
use ix_processor::ffi;
use ix_proto::InvalidField;
use proto::native::{
    IX_VIDEO_SCALE_DEVICE_GPU, ix_video_scale_config, ix_video_scale_params, ix_video_scale_rect, ix_video_scale_size,
};

mod proto {
    include!(concat!(env!("OUT_DIR"), "/ix.video_scale.v1.rs"));
}

unsafe extern "C" {
    fn ix_video_scale() -> *const ffi::ix_processor_type;
    fn ix_video_scale_gpu() -> *const ffi::ix_processor_type;
}

struct VideoScale;

fn check_size(size: &ix_video_scale_size, input: &VideoFormat, path: &str) -> Result<(), InvalidField> {
    if !size.width.is_multiple_of(2) {
        return Err(InvalidField::new(format!("{path}.width"), "is not even"));
    }
    for (name, value, max) in [("width", size.width, input.width), ("height", size.height, input.height)] {
        if value > max {
            return Err(InvalidField::new(format!("{path}.{name}"), format!("{value} is above the input with {max}")));
        }
    }
    Ok(())
}

/// The sum of two fractions such as 0.7 and 0.3 can be slightly above 1.
fn check_crop(crop: &ix_video_scale_rect) -> Result<(), InvalidField> {
    const TOLERANCE: f64 = 1e-6;
    for (name, start, length) in [("width", crop.x, crop.width), ("height", crop.y, crop.height)] {
        if f64::from(start) + f64::from(length) > 1.0 + TOLERANCE {
            return Err(InvalidField::new(format!("crop.{name}"), "the rectangle is not inside of the picture"));
        }
    }
    Ok(())
}

impl MediaFunction for VideoScale {
    const NAME: &str = env!("CARGO_PKG_NAME");
    const VERSION: &str = env!("CARGO_PKG_VERSION");
    type Config = proto::Config;
    type Params = proto::Params;

    fn check(config: &ix_video_scale_config) -> Result<(), InvalidField> {
        check_format(&config.input, "input")?;
        check_size(&config.large, &config.input, "large")?;
        check_size(&config.small, &config.input, "small")
    }

    fn check_params(_: &ix_video_scale_config, params: &ix_video_scale_params) -> Result<(), InvalidField> {
        check_crop(&params.crop)
    }

    fn setup(config: &ix_video_scale_config, setup: &mut Setup<ix_video_scale_params>) -> Result<()> {
        let format =
            |size: &ix_video_scale_size| VideoFormat { width: size.width, height: size.height, ..config.input };
        let on_gpu = config.device == IX_VIDEO_SCALE_DEVICE_GPU;
        let location = if on_gpu { Location::Gpu } else { Location::Host };
        let input = setup.video_input("input", location, Accepts::Within(config.input))?;
        let large = setup.video_output("large", location, &format(&config.large))?;
        let small = setup.video_output("small", location, &format(&config.small))?;
        let process = if on_gpu {
            unsafe { Native::new(&*ix_video_scale_gpu(), config, setup.gpu()?) }?
        } else {
            unsafe { Native::on_host(&*ix_video_scale(), config) }?
        };
        setup.follow(
            input,
            Loop {
                inputs: vec![input],
                outputs: vec![large, small],
                tables: vec![],
                assets: vec![],
                prepare: |_, _: &_, _: &_, _: &_| (),
                process,
            },
        )
    }
}

fn main() -> ExitCode {
    ix_management::run::<VideoScale>()
}
