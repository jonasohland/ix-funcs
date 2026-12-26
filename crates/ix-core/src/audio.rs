//! Audio flows and their blocks of samples. All flows have 48 kHz and 32-bit float samples.

mod sink;
mod source;

use std::slice::{from_raw_parts, from_raw_parts_mut};

use ix_proto::InvalidField;
use serde_json::{Value, json};

pub use self::{sink::AudioSink, source::AudioSource};
use crate::{Error, Result};

pub const SAMPLE_RATE: u32 = 48_000;
/// 10 ms.
pub const DEFAULT_BLOCK_SIZE: u32 = 480;
pub const MAX_BLOCK_SIZE: u32 = 2400;
/// 1 ms. Each block size is a multiple of it.
const BLOCK_SIZE_STEP: u32 = 48;

/// The time in which an input fades in after a gap.
const FADE_LENGTH: u32 = SAMPLE_RATE / 200;

/// `path` is the path of the block size in the config.
pub fn check_block_size(block_size: u32, path: &str) -> Result<(), InvalidField> {
    if (BLOCK_SIZE_STEP..=MAX_BLOCK_SIZE).contains(&block_size) && block_size.is_multiple_of(BLOCK_SIZE_STEP) {
        return Ok(());
    }
    Err(InvalidField::new(path, format!("must be a multiple of {BLOCK_SIZE_STEP} up to {MAX_BLOCK_SIZE}")))
}

const SAMPLES_PER_LINE: usize = 16;

/// Aligns the samples for SIMD instructions.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C, align(64))]
struct Line([f32; SAMPLES_PER_LINE]);

/// The samples of one block. The memory belongs to the function and is not shared with other processes.
/// The address of each channel is a multiple of 64 bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioBuffer {
    lines: Vec<Line>,
    block_size: usize,
}

impl AudioBuffer {
    /// Has silence. Panics if there is no channel or if the block size is not a multiple of 48.
    pub fn new(channel_count: u32, block_size: u32) -> Self {
        const { assert!((BLOCK_SIZE_STEP as usize).is_multiple_of(SAMPLES_PER_LINE)) };
        assert!(channel_count > 0 && block_size > 0 && block_size.is_multiple_of(BLOCK_SIZE_STEP));
        let block_size = block_size as usize;
        let line_count = channel_count as usize * block_size / SAMPLES_PER_LINE;
        Self { lines: vec![Line([0.0; SAMPLES_PER_LINE]); line_count], block_size }
    }

    fn samples(&self) -> &[f32] {
        // A line has only samples and no padding.
        unsafe { from_raw_parts(self.lines.as_ptr().cast(), self.lines.len() * SAMPLES_PER_LINE) }
    }

    fn samples_mut(&mut self) -> &mut [f32] {
        unsafe { from_raw_parts_mut(self.lines.as_mut_ptr().cast(), self.lines.len() * SAMPLES_PER_LINE) }
    }

    /// The number of samples in each channel.
    pub fn block_size(&self) -> usize {
        self.block_size
    }

    pub fn channel_count(&self) -> usize {
        self.samples().len() / self.block_size
    }

    pub fn channels(&self) -> impl ExactSizeIterator<Item = &[f32]> {
        self.samples().chunks_exact(self.block_size)
    }

    pub fn channels_mut(&mut self) -> impl ExactSizeIterator<Item = &mut [f32]> {
        let block_size = self.block_size;
        self.samples_mut().chunks_exact_mut(block_size)
    }

    /// Panics if the channel does not exist.
    pub fn channel(&self, channel: usize) -> &[f32] {
        &self.samples()[channel * self.block_size..][..self.block_size]
    }

    /// Panics if the channel does not exist.
    pub fn channel_mut(&mut self, channel: usize) -> &mut [f32] {
        let block_size = self.block_size;
        &mut self.samples_mut()[channel * block_size..][..block_size]
    }
}

/// Fades in the samples of an input that follow a gap.
#[derive(Default)]
pub(crate) struct FadeIn {
    /// The number of samples since the gap, up to `FADE_LENGTH`.
    position: u32,
    /// The index after the last block. Is empty after a new connection.
    next: Option<u64>,
}

impl FadeIn {
    pub fn restart(&mut self) {
        self.next = None;
    }

    pub fn apply(&mut self, index: u64, block: &mut AudioBuffer) {
        if self.next != Some(index) {
            self.position = 0;
        }
        self.next = Some(index + 1);
        if self.position == FADE_LENGTH {
            return;
        }
        for channel in block.channels_mut() {
            for (sample, position) in channel.iter_mut().zip(self.position..FADE_LENGTH) {
                *sample *= position as f32 / FADE_LENGTH as f32;
            }
        }
        self.position = (self.position + block.block_size() as u32).min(FADE_LENGTH);
    }
}

/// Checks that a flow has the format of this library and the number of channels.
pub(crate) fn check_definition(definition: &Value, channel_count: u32) -> Result<()> {
    let format = |message: String| Err(Error::Format(message));
    if definition["media_type"] != "audio/float32" || definition["bit_depth"] != 32 {
        return format(format!(
            "the media type {} with {} bits is not supported",
            definition["media_type"], definition["bit_depth"]
        ));
    }
    let rate = &definition["sample_rate"];
    let denominator = if rate["denominator"].is_null() { Some(1) } else { rate["denominator"].as_u64() };
    let expected = denominator.and_then(|denominator| denominator.checked_mul(SAMPLE_RATE.into()));
    if expected.is_none() || rate["numerator"].as_u64() != expected {
        return format(format!("the sample rate {rate} is not supported"));
    }
    if definition["channel_count"] != channel_count {
        return format(format!("{} channels instead of {channel_count} are not accepted", definition["channel_count"]));
    }
    Ok(())
}

/// The definition of an output flow. `instance` is the name of the group.
pub fn to_definition(channel_count: u32, flow_id: &str, instance: &str, output: &str) -> Value {
    let label = format!("{instance} {output}");
    json!({
        "id": flow_id,
        "label": label,
        "description": label,
        "parents": [],
        "tags": {"urn:x-nmos:tag:grouphint/v1.0": [format!("{instance}:{output}")]},
        "format": "urn:x-nmos:format:audio",
        "media_type": "audio/float32",
        "sample_rate": {"numerator": SAMPLE_RATE, "denominator": 1},
        "channel_count": channel_count,
        "bit_depth": 32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_size_is_a_multiple_of_one_millisecond() {
        for size in [48, 96, DEFAULT_BLOCK_SIZE, MAX_BLOCK_SIZE] {
            assert!(check_block_size(size, "block_size").is_ok(), "{size}");
        }
        for size in [0, 47, 100, MAX_BLOCK_SIZE + 48] {
            assert!(check_block_size(size, "block_size").is_err(), "{size}");
        }
    }

    #[test]
    fn a_definition_is_only_accepted_with_the_same_format() {
        let definition = to_definition(8, "id", "test", "output");
        assert!(check_definition(&definition, 8).is_ok());
        assert!(check_definition(&definition, 2).is_err());
        let with = |field: &str, value: Value| {
            let mut changed = definition.clone();
            changed[field] = value;
            check_definition(&changed, 8)
        };
        assert!(with("sample_rate", json!({"numerator": 48000})).is_ok());
        assert!(with("sample_rate", json!({"numerator": 96000, "denominator": 2})).is_ok());
        assert!(with("sample_rate", json!({"numerator": 44100})).is_err());
        assert!(with("sample_rate", Value::Null).is_err());
        assert!(with("bit_depth", json!(64)).is_err());
        assert!(with("media_type", json!("video/v210")).is_err());
    }

    #[test]
    fn the_channels_are_aligned() {
        let mut buffer = AudioBuffer::new(3, 48);
        buffer.channel_mut(1).fill(1.0);
        assert_eq!((buffer.channel_count(), buffer.block_size()), (3, 48));
        assert!(buffer.channels().all(|channel| channel.len() == 48 && channel.as_ptr().addr().is_multiple_of(64)));
        let sums: Vec<f32> = buffer.channels().map(|channel| channel.iter().sum()).collect();
        assert_eq!(sums, [0.0, 48.0, 0.0]);
    }

    #[test]
    fn a_fade_continues_in_the_next_block_and_restarts_after_a_gap() {
        let mut fade = FadeIn::default();
        let mut first_and_last = |index| {
            let mut block = AudioBuffer::new(2, 96);
            block.channels_mut().for_each(|channel| channel.fill(240.0));
            fade.apply(index, &mut block);
            assert_eq!(block.channel(0), block.channel(1));
            (block.channel(1)[0], block.channel(1)[95])
        };
        assert_eq!(first_and_last(10), (0.0, 95.0));
        assert_eq!(first_and_last(11), (96.0, 191.0));
        assert_eq!(first_and_last(12), (192.0, 240.0));
        assert_eq!(first_and_last(13), (240.0, 240.0));
        assert_eq!(first_and_last(15), (0.0, 95.0));
        fade.restart();
        let mut block = AudioBuffer::new(1, 96);
        block.channel_mut(0).fill(1.0);
        fade.apply(16, &mut block);
        assert_eq!(block.channel(0)[0], 0.0);
    }
}
