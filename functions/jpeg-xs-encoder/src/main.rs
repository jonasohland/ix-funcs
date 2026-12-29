//! Encodes a v210 flow to JPEG XS and writes the codestreams to a packet flow.

#[cfg(test)]
mod tests;

use std::process::ExitCode;

use ix_core::{
    Loop, MediaFunction, Result, Setup,
    native::Native,
    packets::CodedVideo,
    video::{Accepts, Location, check_format},
};
use ix_processor::ffi;
use ix_proto::{InvalidField, ToNative, v1::native::IX_PIXEL_V210};
use proto::native::ix_jpeg_xs_encoder_config;

mod proto {
    include!(concat!(env!("OUT_DIR"), "/ix.jpeg_xs_encoder.v1.rs"));
}

unsafe extern "C" {
    fn ix_jpeg_xs_encoder() -> *const ffi::ix_processor_type;
    fn ix_jpeg_xs_encoder_codestream_size(
        config: *const ix_jpeg_xs_encoder_config,
        size: *mut usize,
        max_size: *mut usize,
        error: *mut ffi::ix_error,
    ) -> ffi::ix_status;
}

// The generator does not create a C struct without members.
unsafe impl ToNative for proto::Params {
    type Native = ();

    fn write_native(&self, _: &mut ()) -> Result<(), InvalidField> {
        Ok(())
    }
}

/// Returns the size of each codestream in bytes.
fn codestream_size(config: &ix_jpeg_xs_encoder_config) -> Result<usize, InvalidField> {
    let (mut size, mut max_size) = (0, 0);
    ix_processor::call(|error| unsafe { ix_jpeg_xs_encoder_codestream_size(config, &mut size, &mut max_size, error) })
        .map_err(|error| InvalidField::new("format", error.to_string()))?;
    if size > max_size {
        let reason = format!("a codestream has {size} bytes, the maximum for the format is {max_size}");
        return Err(InvalidField::new("bits_per_pixel", reason));
    }
    Ok(size)
}

struct JpegXsEncoder;

impl MediaFunction for JpegXsEncoder {
    const NAME: &str = env!("CARGO_PKG_NAME");
    const VERSION: &str = env!("CARGO_PKG_VERSION");
    type Config = proto::Config;
    type Params = proto::Params;

    fn check(config: &ix_jpeg_xs_encoder_config) -> Result<(), InvalidField> {
        if config.format.pixel != IX_PIXEL_V210 {
            return Err(InvalidField::new("format.pixel", "is not v210"));
        }
        check_format(&config.format, "format")?;
        codestream_size(config).map(drop)
    }

    fn setup(config: &ix_jpeg_xs_encoder_config, setup: &mut Setup<()>) -> Result<()> {
        let max_size = codestream_size(config).map_err(|error| ix_core::Error::Setup(error.to_string()))?;
        let video = CodedVideo { format: config.format, media_type: "video/jxsv", max_size };
        let input = setup.video_input("input", Location::Gpu, Accepts::Only(config.format))?;
        let output = setup.packet_output("output", Location::Gpu, &video)?;
        let process = unsafe { Native::new(&*ix_jpeg_xs_encoder(), config, setup.gpu()?) }?;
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
    ix_management::run::<JpegXsEncoder>()
}
