use std::sync::Arc;

use crate::{
    Error, Grain, Result, Validity,
    gpu::{Memory, RegisteredGrains, Stream},
    mxl::Instance,
    sink::FlowSink,
    video::{Frame, Location, VideoFormat, VideoLayout, check_format, to_definition},
};

struct GpuOutput {
    memory: Memory,
    grains: RegisteredGrains,
}

/// Writes the frames of a loop to a flow. A frame on the GPU is copied into the grain.
pub(crate) struct VideoOutput {
    pub name: String,
    pub location: Location,
    gpu: Option<GpuOutput>,
    layout: VideoLayout,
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
        let location = if gpu.is_some() { Location::Gpu } else { Location::Host };
        Ok(Self { name: name.into(), location, gpu, layout, sink, open: None })
    }

    pub fn head(&self) -> Option<u64> {
        self.sink.head()
    }

    /// Opens the grain and returns the memory for the processor. The index must be after the head.
    pub fn open(&mut self, index: u64) -> Result<Frame> {
        let grain = self.sink.open(index)?.expect("the index is after the head");
        self.layout.check(&grain)?;
        self.open = Some(grain);
        let data = match &self.gpu {
            Some(gpu) => gpu.memory.address().cast(),
            None => grain.data,
        };
        Ok(Frame::new(self.layout, self.location, data))
    }

    /// Adds the copy into the grain to the stream.
    pub fn download(&mut self, stream: Option<&mut Stream>) -> Result<()> {
        if let (Some(gpu), Some(grain), Some(stream)) = (&self.gpu, &self.open, stream) {
            unsafe { stream.copy(gpu.grains.payload(grain).cast(), gpu.memory.address(), self.layout.size()) }?;
        }
        Ok(())
    }

    pub fn commit(&mut self, validity: Validity) -> Result<()> {
        self.open = None;
        self.sink.commit(validity)
    }

    /// Writes an invalid grain, so that readers do not wait for it.
    pub fn skip(&mut self, index: u64) -> Result<()> {
        match self.sink.open(index)? {
            Some(_) => self.sink.commit(Validity::Invalid),
            None => Ok(()),
        }
    }
}
