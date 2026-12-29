//! Outputs with coded media in packet flows. See `docs/packet-flow.md`.

use std::path::Path;

use ix_packet_flow::{Config, EntryInfo, Writer};
use serde_json::{Value, json};

use crate::{
    AssetBuffer, Error, Result, Tick,
    gpu::Memory,
    processor::DataBuffer,
    video::{VideoFormat, check_format, to_definition},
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
    fn to_definition(self, flow_id: &str, instance: &str, output: &str) -> Value {
        let rate = self.format.rate;
        let bits = self.max_size as u64 * 8 * u64::from(rate.numerator);
        let mut definition = to_definition(&self.format, flow_id, instance, output);
        definition["media_type"] = json!(self.media_type);
        definition["bit_rate"] = json!(bits.div_ceil(u64::from(rate.denominator) * 1000));
        definition
    }
}

enum FrameMemory {
    Host(AssetBuffer),
    Registered(Memory),
}

impl FrameMemory {
    fn address(&mut self) -> *mut u8 {
        match self {
            Self::Host(buffer) => buffer.bytes_mut().as_mut_ptr(),
            Self::Registered(memory) => memory.address().cast(),
        }
    }
}

/// Writes the coded frames of a loop to a packet flow. Each entry is a complete frame.
pub(crate) struct PacketOutput {
    name: String,
    /// A frame is copied into the flow in `commit`, because an entry is only complete after the GPU work.
    memory: FrameMemory,
    capacity: usize,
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
        let capacity = video.max_size;
        let slot_size = u32::try_from(capacity.next_multiple_of(SLOT_ALIGNMENT))
            .map_err(|_| Error::Setup(format!("the output {name} has frames with up to {capacity} bytes")))?;
        let memory = match gpu {
            Some(gpu) => FrameMemory::Registered(Memory::registered(gpu, capacity)?),
            None => FrameMemory::Host(AssetBuffer::zeroed(capacity)),
        };
        let definition = video.to_definition(flow_id, instance, name).to_string();
        let writer = Writer::create(domain, flow_id, &definition, Config { slot_count: SLOT_COUNT, slot_size })?;
        Ok(Self { name: name.into(), memory, capacity, writer, head: None, has_skipped: false })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn head(&self) -> Option<u64> {
        self.head
    }

    /// Returns the memory for the processor.
    pub fn open(&mut self) -> DataBuffer {
        DataBuffer { data: self.memory.address(), capacity: self.capacity, size: 0 }
    }

    pub fn commit(&mut self, tick: Tick, size: usize) -> Result<()> {
        assert!(size <= self.capacity, "the processor has written more data than the output {} has", self.name);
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
        let frame = unsafe { std::slice::from_raw_parts(self.memory.address(), size) };
        self.writer.write(frame, info)?;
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
