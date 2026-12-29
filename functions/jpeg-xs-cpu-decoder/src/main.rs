//! Decodes a packet flow with JPEG XS to a v210 flow on the CPU.

#[cfg(test)]
mod tests;

use std::process::ExitCode;

use ix_core::{
    Loop, MediaFunction, Result, Setup,
    native::Native,
    packets::CodedVideo,
    video::{Location, check_format},
};
use ix_processor::ffi;
use ix_proto::{InvalidField, ToNative, v1::native::IX_PIXEL_V210};
use proto::native::ix_jpeg_xs_cpu_decoder_config;

mod proto {
    include!(concat!(env!("OUT_DIR"), "/ix.jpeg_xs_cpu_decoder.v1.rs"));
}

unsafe extern "C" {
    fn ix_jpeg_xs_cpu_decoder() -> *const ffi::ix_processor_type;
}

// The generator does not create a C struct without members.
unsafe impl ToNative for proto::Params {
    type Native = ();

    fn write_native(&self, _: &mut ()) -> Result<(), InvalidField> {
        Ok(())
    }
}

/// The maximum size of a codestream in bytes.
fn max_size(config: &ix_jpeg_xs_cpu_decoder_config) -> usize {
    let pixels = f64::from(config.format.width) * f64::from(config.format.height);
    (pixels * f64::from(config.max_bits_per_pixel) / 8.0) as usize
}

struct JpegXsCpuDecoder;

impl MediaFunction for JpegXsCpuDecoder {
    const NAME: &str = env!("CARGO_PKG_NAME");
    const VERSION: &str = env!("CARGO_PKG_VERSION");
    type Config = proto::Config;
    type Params = proto::Params;

    fn check(config: &ix_jpeg_xs_cpu_decoder_config) -> Result<(), InvalidField> {
        if config.format.pixel != IX_PIXEL_V210 {
            return Err(InvalidField::new("format.pixel", "is not v210"));
        }
        if !config.format.width.is_multiple_of(2) {
            return Err(InvalidField::new("format.width", "is not even"));
        }
        check_format(&config.format, "format")
    }

    fn setup(config: &ix_jpeg_xs_cpu_decoder_config, setup: &mut Setup<()>) -> Result<()> {
        let video = CodedVideo { format: config.format, media_type: "video/jxsv", max_size: max_size(config) };
        let input = setup.packet_input("input", Location::Host, &video)?;
        let output = setup.video_output("output", Location::Host, &config.format)?;
        let process = unsafe { Native::on_host(&*ix_jpeg_xs_cpu_decoder(), config) }?;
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
    ix_management::run::<JpegXsCpuDecoder>()
}
