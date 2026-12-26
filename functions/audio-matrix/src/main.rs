//! Mixes each output channel of an audio flow from any of the input channels.

#[cfg(test)]
mod tests;

use std::process::ExitCode;

use ix_core::{Loop, MediaFunction, Result, Setup, audio::check_block_size, native::Native};
use ix_processor::ffi;
use ix_proto::InvalidField;
use proto::native::{ix_audio_matrix_config, ix_audio_matrix_params};

mod proto {
    include!(concat!(env!("OUT_DIR"), "/ix.audio_matrix.v1.rs"));
}

unsafe extern "C" {
    fn ix_audio_matrix() -> *const ffi::ix_processor_type;
}

struct AudioMatrix;

impl MediaFunction for AudioMatrix {
    const NAME: &str = env!("CARGO_PKG_NAME");
    const VERSION: &str = env!("CARGO_PKG_VERSION");
    type Config = proto::Config;
    type Params = proto::Params;

    fn check(config: &ix_audio_matrix_config) -> Result<(), InvalidField> {
        check_block_size(config.block_size, "block_size")
    }

    fn setup(config: &ix_audio_matrix_config, setup: &mut Setup<ix_audio_matrix_params>) -> Result<()> {
        let input = setup.audio_input("input", config.inputs)?;
        let output = setup.audio_output("output", config.outputs)?;
        let crosspoints =
            setup.table::<proto::Crosspoint>("crosspoints", config.inputs * config.outputs, |_| Ok(()))?;
        let outputs = setup.table::<proto::Output>("outputs", config.outputs, |_| Ok(()))?;
        let process = unsafe { Native::on_host(&*ix_audio_matrix(), config) }?;
        setup.follow_blocks(
            input,
            config.block_size,
            Loop {
                inputs: vec![input],
                outputs: vec![output],
                tables: vec![crosspoints.id(), outputs.id()],
                assets: vec![],
                prepare: |_, _: &_, _: &_, _: &_| (),
                process,
            },
        )
    }
}

fn main() -> ExitCode {
    ix_management::run::<AudioMatrix>()
}
