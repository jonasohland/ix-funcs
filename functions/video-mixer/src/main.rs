//! Cuts, mixes and wipes between four v210 flows on the GPU.

#[cfg(test)]
mod tests;

use std::process::ExitCode;

use ix_core::{
    Assets, Inputs, Loop, MediaFunction, Result, Setup, Tables, Tick,
    native::Native,
    video::{Accepts, Location, check_format},
};
use ix_processor::ffi;
use ix_proto::InvalidField;
use proto::native::{IX_VIDEO_MIXER_INPUT_A, ix_video_mixer_config, ix_video_mixer_params};
use values::native::ix_video_mixer_internal_values;

mod proto {
    include!(concat!(env!("OUT_DIR"), "/ix.video_mixer.v1.rs"));
}

#[allow(dead_code)]
mod values {
    include!(concat!(env!("OUT_DIR"), "/ix.video_mixer.internal.v1.rs"));
}

unsafe extern "C" {
    fn ix_video_mixer() -> *const ffi::ix_processor_type;
}

const INPUTS: [&str; 4] = ["input_a", "input_b", "input_c", "input_d"];

/// `TRANSITION_END` in `transition.hpp`.
const TRANSITION_END: u32 = 16384;

/// The position of a value of the enum `Input`.
fn position(input: u32) -> u32 {
    input - IX_VIDEO_MIXER_INPUT_A
}

/// Calculates the pictures on the outputs for a TAI time.
fn values_at(time: u64, params: &ix_video_mixer_params) -> ix_video_mixer_internal_values {
    let transition = &params.transition;
    let preview = position(params.preview);
    let only =
        |input| ix_video_mixer_internal_values { from: position(input), to: position(input), amount: 0, preview };
    let duration = u64::from(transition.duration_ms) * 1_000_000;
    if duration == 0 {
        return only(params.program);
    }
    let elapsed = time.saturating_sub(transition.start).min(duration);
    // At most 2^36 * 2^14.
    let amount = ((elapsed * u64::from(TRANSITION_END) + duration / 2) / duration) as u32;
    match amount {
        0 => only(transition.from),
        TRANSITION_END => only(params.program),
        _ => ix_video_mixer_internal_values {
            from: position(transition.from),
            to: position(params.program),
            amount,
            preview,
        },
    }
}

/// Whether one of the outputs needs the input at this position.
fn is_needed(input: u32, values: &ix_video_mixer_internal_values) -> bool {
    [values.from, values.to, values.preview].contains(&input)
}

struct VideoMixer;

impl MediaFunction for VideoMixer {
    const NAME: &str = env!("CARGO_PKG_NAME");
    const VERSION: &str = env!("CARGO_PKG_VERSION");
    type Config = proto::Config;
    type Params = proto::Params;

    fn check(config: &ix_video_mixer_config) -> Result<(), InvalidField> {
        check_format(&config.format, "format")?;
        if !config.format.width.is_multiple_of(2) {
            return Err(InvalidField::new("format.width", "is not even"));
        }
        Ok(())
    }

    fn setup(config: &ix_video_mixer_config, setup: &mut Setup<ix_video_mixer_params>) -> Result<()> {
        let mut inputs = Vec::with_capacity(INPUTS.len());
        for name in INPUTS {
            inputs.push(setup.video_input(name, Location::Gpu, Accepts::Only(config.format))?);
        }
        let program = setup.video_output("program", Location::Gpu, &config.format)?;
        let preview = setup.video_output("preview", Location::Gpu, &config.format)?;
        let process = unsafe { Native::new(&*ix_video_mixer(), config, setup.gpu()?) }?;
        let ids = inputs.clone();
        let prepare = move |tick: Tick, params: &ix_video_mixer_params, _: &Tables, _: &Assets, inputs: &mut Inputs| {
            let values = values_at(tick.time, params);
            for (input, id) in (0..).zip(&ids) {
                if !is_needed(input, &values) {
                    inputs.skip(*id);
                }
            }
            values
        };
        setup.timeline(
            config.format.rate,
            config.max_repeats,
            Loop { inputs, outputs: vec![program, preview], tables: vec![], assets: vec![], prepare, process },
        )
    }
}

fn main() -> ExitCode {
    ix_management::run::<VideoMixer>()
}
