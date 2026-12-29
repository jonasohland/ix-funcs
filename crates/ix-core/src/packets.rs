//! Inputs and outputs with coded media in packet flows. See `docs/packet-flow.md`.

mod source;

use std::path::Path;

use ix_packet_flow::{Config, EntryInfo, Writer};
use serde_json::{Value, json};

pub(crate) use self::source::PacketSource;
use crate::{
    AssetBuffer, Error, Result, Tick,
    gpu::Memory,
    processor::DataBuffer,
    video::{Accepts, VideoFormat, check_format, read_format, to_definition},
};

/// The number of frames in a flow. Each frame has one slot.
const SLOT_COUNT: u32 = 16;
const SLOT_ALIGNMENT: usize = 64;

/// Coded video in which each frame can be decoded without the others.
#[derive(Clone, Copy, Debug)]
pub struct CodedVideo {
    pub format: VideoFormat,
    /// For example `video/jxsv`.
    pub media_type: &'static str,
    /// The maximum size of a coded frame in bytes.
    pub max_size: usize,
}

impl CodedVideo {
    /// The definition of a packet flow.
    pub fn to_definition(self, flow_id: &str, instance: &str, output: &str) -> Value {
        let mut definition = to_definition(&self.format, flow_id, instance, output);
        definition["media_type"] = json!(self.media_type);
        definition["bit_rate"] = json!(self.bit_rate());
        definition
    }

    /// The maximum, in kbit/s.
    fn bit_rate(&self) -> u64 {
        let rate = self.format.rate;
        let bits = self.max_size as u64 * 8 * u64::from(rate.numerator);
        bits.div_ceil(u64::from(rate.denominator) * 1000)
    }

    /// Whether a flow has the same format and media type, and not a higher bit rate.
    fn check(&self, flow: &CodedVideoInfo) -> Result<()> {
        if flow.media_type != self.media_type {
            return Err(Error::Format(format!("{} is not accepted, only {}", flow.media_type, self.media_type)));
        }
        if flow.bit_rate > self.bit_rate() {
            let (bit_rate, max) = (flow.bit_rate, self.bit_rate());
            return Err(Error::Format(format!(
                "a bit rate of {bit_rate} kbit/s is not accepted, the maximum is {max}"
            )));
        }
        Accepts::Only(self.format).check(&flow.format)
    }

    /// The ring for one complete frame in each slot.
    pub fn ring(&self) -> Result<Config> {
        let slot_size = u32::try_from(self.max_size.next_multiple_of(SLOT_ALIGNMENT))
            .map_err(|_| Error::Setup(format!("frames with up to {} bytes are too large", self.max_size)))?;
        Ok(Config { slot_count: SLOT_COUNT, slot_size })
    }
}

/// What a reader needs from the definition of a packet flow with video.
#[derive(Clone, Debug)]
pub struct CodedVideoInfo {
    pub format: VideoFormat,
    pub media_type: String,
    /// The maximum, in kbit/s.
    pub bit_rate: u64,
}

impl CodedVideoInfo {
    pub fn from_definition(definition: &str) -> Result<Self> {
        let definition: Value = serde_json::from_str(definition)?;
        let missing = |name| Error::Format(format!("the flow definition has no valid {name}"));
        Ok(Self {
            format: read_format(&definition)?,
            media_type: definition["media_type"].as_str().ok_or_else(|| missing("media_type"))?.into(),
            bit_rate: definition["bit_rate"].as_u64().ok_or_else(|| missing("bit_rate"))?,
        })
    }
}

/// Host memory for one frame.
pub(crate) struct FrameMemory {
    memory: HostMemory,
    capacity: usize,
}

enum HostMemory {
    Plain(AssetBuffer),
    /// For a processor on the GPU.
    Registered(Memory),
}

impl FrameMemory {
    pub fn new(capacity: usize, gpu: Option<i32>) -> Result<Self> {
        let memory = match gpu {
            Some(gpu) => HostMemory::Registered(Memory::registered(gpu, capacity)?),
            None => HostMemory::Plain(AssetBuffer::zeroed(capacity)),
        };
        Ok(Self { memory, capacity })
    }

    fn address(&mut self) -> *mut u8 {
        match &mut self.memory {
            HostMemory::Plain(buffer) => buffer.bytes_mut().as_mut_ptr(),
            HostMemory::Registered(memory) => memory.address().cast(),
        }
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.address(), self.capacity) }
    }

    /// The memory for the processor.
    pub fn buffer(&mut self, size: usize) -> DataBuffer {
        DataBuffer { data: self.address(), capacity: self.capacity, size }
    }
}

/// Writes the coded frames of a loop to a packet flow. Each entry is a complete frame.
pub(crate) struct PacketOutput {
    name: String,
    /// A frame is copied into the flow in `commit`, because an entry is only complete after the GPU work.
    memory: FrameMemory,
    writer: Writer,
    /// The index of the last frame that was written or skipped.
    head: Option<u64>,
    /// Whether a frame was skipped since the last one that was written.
    has_skipped: bool,
}

impl PacketOutput {
    /// Creates the flow.
    pub fn new(
        domain: &Path,
        instance: &str,
        name: &str,
        flow_id: &str,
        video: &CodedVideo,
        gpu: Option<i32>,
    ) -> Result<Self> {
        check_format(&video.format, "format").map_err(|error| Error::Format(error.to_string()))?;
        let ring = video.ring()?;
        let memory = FrameMemory::new(video.max_size, gpu)?;
        let definition = video.to_definition(flow_id, instance, name).to_string();
        let writer = Writer::create(domain, flow_id, &definition, ring)?;
        Ok(Self { name: name.into(), memory, writer, head: None, has_skipped: false })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn head(&self) -> Option<u64> {
        self.head
    }

    /// Returns the memory for the processor.
    pub fn open(&mut self) -> DataBuffer {
        self.memory.buffer(0)
    }

    pub fn commit(&mut self, tick: Tick, size: usize) -> Result<()> {
        assert!(size <= self.memory.capacity, "the processor has written more data than the output {} has", self.name);
        if size == 0 {
            return Err(Error::Setup(format!("the processor has not set the size of the output {}", self.name)));
        }
        let time = tick.time as i64;
        let info = EntryInfo {
            presentation_time: time,
            decoding_time: time,
            keyframe: true,
            discontinuity: self.has_skipped || self.head.is_some_and(|head| head + 1 != tick.index),
            end_of_frame: true,
        };
        self.writer.write(&self.memory.bytes_mut()[..size], info)?;
        self.head = Some(tick.index);
        self.has_skipped = false;
        Ok(())
    }

    /// The next entry then has the flag `discontinuity`.
    pub fn skip(&mut self, index: u64) {
        if self.head < Some(index) {
            self.head = Some(index);
            self.has_skipped = true;
        }
    }
}

#[cfg(test)]
mod tests;
