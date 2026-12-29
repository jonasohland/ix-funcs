use std::sync::Arc;

use crate::{
    Error, Grain, Result, Tick, Validity,
    audio::{self, AudioSink},
    gpu::{Memory, RegisteredGrains, Stream},
    mxl::Instance,
    packets::PacketOutput,
    processor::{Media, MediaKind, Slot},
    sink::FlowSink,
    video::{Frame, Location, VideoColor, VideoFormat, VideoLayout, check_format, to_definition},
};

/// An output of a loop.
pub(crate) enum Output {
    Video(VideoOutput),
    Audio(AudioOutput),
    Packets(PacketOutput),
}

impl Output {
    pub fn slot(&self) -> Slot {
        match self {
            Self::Video(output) => {
                Slot { name: output.name.clone(), media: MediaKind::Video, location: output.location() }
            }
            Self::Audio(output) => {
                Slot { name: output.name.clone(), media: MediaKind::Audio, location: Location::Host }
            }
            Self::Packets(output) => {
                Slot { name: output.name().into(), media: MediaKind::Data, location: Location::Host }
            }
        }
    }

    /// The index of the last committed grain, block or frame.
    pub fn head(&self) -> Option<u64> {
        match self {
            Self::Video(output) => output.sink.head(),
            Self::Audio(output) => output.sink.head(),
            Self::Packets(output) => output.head(),
        }
    }

    /// Prepares the memory for the processor. The index must be after the head.
    pub fn open(&mut self, index: u64, media: &mut Media) -> Result<()> {
        match self {
            Self::Video(output) => *media = Media::Video(output.open(index)?),
            Self::Audio(_) => {}
            Self::Packets(output) => *media = Media::Data(output.open()),
        }
        Ok(())
    }

    /// Adds the copy into the grain to the stream.
    pub fn download(&mut self, stream: Option<&mut Stream>) -> Result<()> {
        match self {
            Self::Video(output) => output.download(stream),
            Self::Audio(_) | Self::Packets(_) => Ok(()),
        }
    }

    pub fn commit(&mut self, tick: Tick, media: &Media, validity: Validity) -> Result<()> {
        match self {
            Self::Video(output) => output.commit(validity),
            Self::Audio(output) => match validity {
                Validity::Valid => output.sink.write(tick.index, media.audio()).map(drop),
                Validity::Invalid => output.sink.write_silence(tick.index).map(drop),
            },
            Self::Packets(output) => match validity {
                Validity::Valid => output.commit(tick, media.data().size),
                Validity::Invalid => {
                    output.skip(tick.index);
                    Ok(())
                }
            },
        }
    }

    /// Writes an invalid grain or a block of silence, so that readers do not wait for it. A packet flow has no
    /// entry for this index.
    pub fn skip(&mut self, index: u64) -> Result<()> {
        match self {
            Self::Video(output) => output.skip(index),
            Self::Audio(output) => output.sink.write_silence(index).map(drop),
            Self::Packets(output) => {
                output.skip(index);
                Ok(())
            }
        }
    }
}

/// Writes the blocks of a loop to a flow.
pub(crate) struct AudioOutput {
    name: String,
    sink: AudioSink,
}

impl AudioOutput {
    /// Creates the flow.
    pub fn new(
        instance: Arc<Instance>,
        instance_name: &str,
        name: &str,
        flow_id: &str,
        channel_count: u32,
        block_size: u32,
    ) -> Result<Self> {
        let definition = audio::to_definition(channel_count, flow_id, instance_name, name);
        Ok(Self { name: name.into(), sink: AudioSink::create(instance, &definition, block_size)? })
    }
}

struct GpuOutput {
    memory: Memory,
    grains: RegisteredGrains,
}

/// Writes the frames of a loop to a flow. A frame on the GPU is copied into the grain.
pub(crate) struct VideoOutput {
    name: String,
    gpu: Option<GpuOutput>,
    layout: VideoLayout,
    color: VideoColor,
    sink: FlowSink,
    open: Option<Grain>,
}

// The pointer in `open` belongs to the sink.
unsafe impl Send for VideoOutput {}

impl VideoOutput {
    /// Creates the flow. `gpu` is empty if the output is on the host.
    pub fn new(
        instance: Arc<Instance>,
        instance_name: &str,
        name: &str,
        flow_id: &str,
        format: &VideoFormat,
        gpu: Option<i32>,
    ) -> Result<Self> {
        check_format(format, "format").map_err(|error| Error::Format(error.to_string()))?;
        let layout = VideoLayout::new(format)?;
        let sink = FlowSink::create(instance, &to_definition(format, flow_id, instance_name, name))?;
        let gpu = match gpu {
            Some(gpu) => Some(GpuOutput {
                memory: Memory::new(gpu, layout.size())?,
                grains: RegisteredGrains::new(gpu, sink.directory(), sink.grain_count(), layout.size())?,
            }),
            None => None,
        };
        Ok(Self { name: name.into(), gpu, layout, color: VideoColor::new(format), sink, open: None })
    }

    fn location(&self) -> Location {
        if self.gpu.is_some() { Location::Gpu } else { Location::Host }
    }

    /// Opens the grain and returns the memory for the processor.
    fn open(&mut self, index: u64) -> Result<Frame> {
        let grain = self.sink.open(index)?.expect("the index is after the head");
        self.layout.check(&grain)?;
        self.open = Some(grain);
        let data = match &self.gpu {
            Some(gpu) => gpu.memory.address().cast(),
            None => grain.data,
        };
        Ok(Frame::new(self.layout, self.color, self.location(), data))
    }

    fn download(&mut self, stream: Option<&mut Stream>) -> Result<()> {
        let Some(gpu) = &self.gpu else { return Ok(()) };
        let stream = stream.expect("a loop with slots on the GPU has a stream");
        let grain = self.open.as_ref().expect("the grain is open until the commit");
        unsafe { stream.copy(gpu.grains.payload(grain).cast(), gpu.memory.address(), self.layout.size()) }?;
        Ok(())
    }

    fn commit(&mut self, validity: Validity) -> Result<()> {
        self.open = None;
        self.sink.commit(validity)
    }

    fn skip(&mut self, index: u64) -> Result<()> {
        match self.sink.open(index)? {
            Some(_) => self.sink.commit(Validity::Invalid),
            None => Ok(()),
        }
    }
}
