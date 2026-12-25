use std::sync::Arc;

use crate::{
    Result,
    exchange::Exchange,
    gpu::{Memory, RegisteredGrains, Stream},
    mxl::Instance,
    source::FlowSource,
    video::{Accepts, Frame, Location, VideoLayout, from_definition},
    wait::ThreadCounter,
};

/// An open flow that an input has accepted.
pub(crate) struct Connection {
    pub source: FlowSource,
    pub flow_id: String,
    layout: VideoLayout,
    /// The mapping for uploads, if the input is on the GPU.
    grains: Option<RegisteredGrains>,
}

/// The part of an input that its loop uses.
pub(crate) struct VideoInput {
    pub name: String,
    pub location: Location,
    /// GPU memory for one frame.
    memory: Option<Memory>,
    connection: Option<Box<Option<Connection>>>,
    exchange: Arc<Exchange<Option<Connection>>>,
}

impl VideoInput {
    pub fn connection(&mut self) -> Option<&mut Connection> {
        self.connection.as_mut()?.as_mut().as_mut()
    }

    /// Takes a new connection. Must not be called while the GPU uses the current one.
    pub fn update(&mut self) -> bool {
        let Some(new) = self.exchange.take() else { return false };
        if let Some(old) = self.connection.replace(new) {
            self.exchange.give_back(old);
        }
        true
    }

    /// Passes the connection back, because the flow can only be opened again after it is released.
    pub fn close(&mut self) {
        if let Some(old) = self.connection.take() {
            self.exchange.give_back(old);
        }
    }

    /// Returns the frame in the memory of the input. Is empty if the grain is lost.
    pub fn frame(&mut self, index: u64, stream: Option<&mut Stream>) -> Result<Option<Frame>> {
        let Some(connection) = self.connection.as_mut().and_then(|connection| connection.as_mut().as_mut()) else {
            return Ok(None);
        };
        let Some(grain) = connection.source.grain(index)? else { return Ok(None) };
        let layout = connection.layout;
        layout.check(&grain)?;
        let data = match (&self.memory, &connection.grains, stream) {
            (Some(memory), Some(grains), Some(stream)) => {
                let target = memory.address();
                // The memory of the input is allocated for the largest format that it accepts.
                unsafe { stream.copy(target, grains.payload(&grain).cast(), layout.size()) }?;
                target.cast()
            }
            _ => grain.data,
        };
        Ok(Some(Frame::new(layout, self.location, data)))
    }
}

/// The part of an input that opens flows.
pub(crate) struct Connector {
    pub name: String,
    accepts: Accepts,
    /// Is empty if the input is on the host.
    gpu: Option<i32>,
    exchange: Arc<Exchange<Option<Connection>>>,
}

impl Connector {
    pub fn connect(&self, instance: &Arc<Instance>, flow_id: &str, counter: &ThreadCounter) -> Result<()> {
        // A closed flow must be released before it can be opened again.
        self.exchange.collect();
        let source = FlowSource::open(instance.clone(), flow_id)?;
        let format = from_definition(&instance.flow_definition(flow_id)?)?;
        self.accepts.check(&format)?;
        let layout = VideoLayout::new(&format)?;
        let grains = match self.gpu {
            Some(gpu) => Some(RegisteredGrains::new(gpu, source.directory(), source.grain_count(), layout.size())?),
            None => None,
        };
        self.send(Some(Connection { source, flow_id: flow_id.into(), layout, grains }), counter);
        Ok(())
    }

    pub fn disconnect(&self, counter: &ThreadCounter) {
        self.send(None, counter);
    }

    pub fn collect(&self) {
        self.exchange.collect();
    }

    fn send(&self, connection: Option<Connection>, counter: &ThreadCounter) {
        self.exchange.send(Box::new(connection));
        counter.wake();
    }
}

pub(crate) fn video_input(
    name: &str,
    location: Location,
    accepts: Accepts,
    gpu: Option<i32>,
) -> Result<(VideoInput, Connector)> {
    let size = accepts.max_size()?;
    let memory = gpu.map(|gpu| Memory::new(gpu, size)).transpose()?;
    let exchange = Arc::<Exchange<Option<Connection>>>::default();
    let input = VideoInput { name: name.into(), location, memory, connection: None, exchange: exchange.clone() };
    Ok((input, Connector { name: name.into(), accepts, gpu, exchange }))
}
