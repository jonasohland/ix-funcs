//! Inverts the samples of a v210 flow.

use std::process::ExitCode;

use ix_core::{
    Loop, MediaFunction, Result, Setup,
    gpu::Native,
    video::{Accepts, Location, check_format},
};
use ix_processor::ffi;
use ix_proto::InvalidField;
use proto::native::{ix_video_invert_config, ix_video_invert_params};

mod proto {
    include!(concat!(env!("OUT_DIR"), "/ix.video_invert.v1.rs"));
}

unsafe extern "C" {
    fn ix_video_invert() -> *const ffi::ix_processor_type;
}

struct VideoInvert;

impl MediaFunction for VideoInvert {
    const NAME: &str = env!("CARGO_PKG_NAME");
    const VERSION: &str = env!("CARGO_PKG_VERSION");
    type Config = proto::Config;
    type Params = proto::Params;

    fn check(config: &ix_video_invert_config) -> std::result::Result<(), InvalidField> {
        check_format(&config.format, "format")
    }

    fn setup(config: &ix_video_invert_config, setup: &mut Setup<ix_video_invert_params>) -> Result<()> {
        let input = setup.video_input("input", Location::Gpu, Accepts::Only(config.format))?;
        let output = setup.video_output("output", Location::Gpu, &config.format)?;
        let process = unsafe { Native::new(&*ix_video_invert(), config, setup.gpu()?) }?;
        setup.follow(
            input,
            Loop {
                inputs: vec![input],
                outputs: vec![output],
                tables: vec![],
                assets: vec![],
                prepare: |_, _: &_, _: &_, _: &_| (),
                process,
            },
        )
    }
}

fn main() -> ExitCode {
    ix_management::run::<VideoInvert>()
}
