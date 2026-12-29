mod aligned;

use std::sync::Arc;

pub(crate) use self::aligned::{AlignedInput, Arrival};
use crate::{
    Availability, Result,
    audio::{AudioSource, FadeIn, check_definition},
    exchange::{Exchange, Object},
    gpu::{RegisteredGrains, UploadTarget, Uploads},
    mxl::Instance,
    packets::{CodedVideo, FrameMemory, PacketSource},
    processor::{Media, MediaKind, Slot},
    running::Event,
    source::{FlowSource, Source},
    video::{Accepts, Frame, Location, VideoColor, VideoLayout, from_definition},
    wait::ThreadCounter,
};

/// Which grain of its flow an input of a `timeline` loop uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Select {
    /// The grain at the time of the tick.
    #[default]
    At,
    /// The newest complete grain. The loop does not wait for this input, and the last good grain stays until
    /// the input is disconnected.
    Latest,
}

/// An open flow that an input has accepted.
pub(crate) struct Connection {
    pub flow_id: String,
    flow: Flow,
}

enum Flow {
    Video {
        source: FlowSource,
        layout: VideoLayout,
        color: VideoColor,
        /// The mapping for uploads, if the input is on the GPU.
        grains: Option<RegisteredGrains>,
    },
    Audio(AudioSource),
    Packets(PacketSource),
}

impl Connection {
    pub fn source(&mut self) -> &mut dyn Source {
        match &mut self.flow {
            Flow::Video { source, .. } => source,
            Flow::Audio(source) => source,
            Flow::Packets(source) => source,
        }
    }

    fn release(self) {
        if let Flow::Video { grains: Some(grains), .. } = self.flow {
            grains.release();
        }
    }
}

enum Kind {
    Video {
        /// GPU memory for one frame.
        memory: Option<UploadTarget>,
    },
    Audio(FadeIn),
    /// Memory for one frame.
    Packets(FrameMemory),
}

/// The part of an input that its loop uses.
pub(crate) struct Input {
    pub name: String,
    pub select: Select,
    kind: Kind,
    connection: Option<Box<Object<Option<Connection>>>>,
    exchange: Arc<Exchange<Option<Connection>>>,
}

impl Input {
    pub fn slot(&self) -> Slot {
        let (media, location) = match &self.kind {
            Kind::Video { memory: Some(_) } => (MediaKind::Video, Location::Gpu),
            Kind::Video { memory: None } => (MediaKind::Video, Location::Host),
            Kind::Audio(_) => (MediaKind::Audio, Location::Host),
            Kind::Packets(_) => (MediaKind::Data, Location::Host),
        };
        Slot { name: self.name.clone(), media, location }
    }

    pub fn connection(&mut self) -> Option<&mut Connection> {
        self.connection.as_mut()?.as_mut().as_mut()
    }

    /// Takes a new connection. Must not be called while the GPU uses the current one.
    pub fn update(&mut self) -> bool {
        let Some(new) = self.take_new() else { return false };
        self.replace(new);
        true
    }

    /// Returns a new connection. `replace` must be called with it.
    fn take_new(&self) -> Option<Box<Object<Option<Connection>>>> {
        self.exchange.take()
    }

    fn replace(&mut self, new: Box<Object<Option<Connection>>>) {
        if let Some(old) = self.connection.replace(new) {
            self.exchange.give_back(old);
        }
        if let Kind::Audio(fade) = &mut self.kind {
            fade.restart();
        }
    }

    /// The event after a new connection was taken.
    pub fn connection_event(&mut self) -> Event {
        let flow_id = self.connection().map(|connection| connection.flow_id.clone());
        let input = self.name.clone();
        match flow_id {
            Some(flow_id) => Event::Connected { input, flow_id },
            None => Event::Disconnected { input },
        }
    }

    /// Passes the connection back, because the flow can only be opened again after it is released.
    pub fn close(&mut self) {
        if let Some(old) = self.connection.take() {
            self.exchange.give_back(old);
        }
    }

    /// Reads the media of one tick. Audio is copied into `media`, and a coded frame into the memory of the input.
    /// Returns false if it is lost.
    pub fn read(&mut self, index: u64, uploads: Option<&mut Uploads>, media: &mut Media) -> Result<bool> {
        let Some(connection) = self.connection.as_mut().and_then(|connection| connection.as_mut().as_mut()) else {
            return Ok(false);
        };
        match (&mut self.kind, &mut connection.flow, media) {
            (Kind::Video { memory }, Flow::Video { source, layout, color, grains }, Media::Video(frame)) => {
                let Some(grain) = source.grain(index)? else { return Ok(false) };
                layout.check(&grain)?;
                *frame = match (memory, grains) {
                    (Some(memory), Some(grains)) => {
                        let uploads = uploads.expect("a loop with slots on the GPU has a stream for uploads");
                        // The memory of the input is allocated for the largest format that it accepts.
                        unsafe { uploads.copy(memory, grains.payload(&grain).cast(), layout.size()) }?;
                        let frame = Frame::new(*layout, *color, Location::Gpu, memory.address().cast());
                        Frame { ready: memory.ready(), ..frame }
                    }
                    (None, None) => Frame::new(*layout, *color, Location::Host, grain.data),
                    _ => unreachable!("the flow was opened for the location of its input"),
                };
                Ok(true)
            }
            (Kind::Audio(fade), Flow::Audio(source), Media::Audio(block)) => {
                if source.read(index, block)? != Availability::Ready {
                    return Ok(false);
                }
                fade.apply(index, block);
                Ok(true)
            }
            (Kind::Packets(memory), Flow::Packets(source), Media::Data(buffer)) => {
                let Some(size) = source.read(memory.bytes_mut())? else { return Ok(false) };
                *buffer = memory.buffer(size);
                Ok(true)
            }
            _ => unreachable!("the input, its flow and its memory have the same kind of media"),
        }
    }

    /// Whether the media was not overwritten during the tick.
    pub fn is_intact(&mut self, index: u64) -> Result<bool> {
        match &mut self.connection().expect("the input is connected during a tick").flow {
            Flow::Video { source, .. } => Ok(source.check(index)? == Availability::Ready),
            // The processor uses a copy, which `read` has checked.
            Flow::Audio(_) | Flow::Packets(_) => Ok(true),
        }
    }
}

#[derive(Clone)]
enum AcceptedFlow {
    Video {
        accepts: Accepts,
        /// Is empty if the input is on the host.
        gpu: Option<i32>,
    },
    Audio {
        channel_count: u32,
        block_size: u32,
    },
    Packets(CodedVideo),
}

struct Destination {
    exchange: Arc<Exchange<Option<Connection>>>,
    counter: ThreadCounter,
}

impl Destination {
    fn send(&self, connection: Option<Connection>) {
        if let Some(replaced) = self.exchange.send(Object::new(connection)) {
            self.exchange.give_back(replaced);
        }
        self.counter.wake();
    }

    fn old_flows(&self) -> OldFlows {
        OldFlows(self.exchange.clone())
    }
}

/// The part of an input that the management layer uses.
pub(crate) struct Connector {
    pub name: String,
    accepts: AcceptedFlow,
    exchange: Arc<Exchange<Option<Connection>>>,
}

impl Connector {
    pub fn request(&self, instance: &Arc<Instance>, flow_id: &str, counter: &ThreadCounter) -> FlowRequest {
        FlowRequest {
            instance: instance.clone(),
            flow_id: flow_id.into(),
            accepts: self.accepts.clone(),
            destination: self.destination(counter),
        }
    }

    /// The layout and the color of a black frame with the largest accepted size. Is empty for audio and coded video.
    pub fn largest_frame(&self) -> Result<Option<(VideoLayout, VideoColor)>> {
        match &self.accepts {
            AcceptedFlow::Video { accepts, .. } => accepts.largest_frame().map(Some),
            AcceptedFlow::Audio { .. } | AcceptedFlow::Packets(_) => Ok(None),
        }
    }

    pub fn old_flows(&self) -> OldFlows {
        OldFlows(self.exchange.clone())
    }

    pub fn disconnect(&self, counter: &ThreadCounter) {
        self.destination(counter).send(None);
    }

    fn destination(&self, counter: &ThreadCounter) -> Destination {
        Destination { exchange: self.exchange.clone(), counter: counter.clone() }
    }
}

/// Opens a flow for an input. It does not need the instance, so another thread can use it.
pub struct FlowRequest {
    instance: Arc<Instance>,
    flow_id: String,
    accepts: AcceptedFlow,
    destination: Destination,
}

impl FlowRequest {
    /// Fails if the flow does not exist or if the input does not accept its format. This can take
    /// 100 ms, because it registers the memory of the flow with CUDA.
    pub fn open(self) -> Result<OpenFlow> {
        // A closed flow must be released before it can be opened again.
        self.destination.old_flows().release();
        let flow = match self.accepts {
            AcceptedFlow::Video { accepts, gpu } => {
                let source = FlowSource::open(self.instance.clone(), &self.flow_id)?;
                let format = from_definition(&self.instance.flow_definition(&self.flow_id)?)?;
                accepts.check(&format)?;
                let layout = VideoLayout::new(&format)?;
                let grains = gpu
                    .map(|gpu| RegisteredGrains::new(gpu, source.directory(), source.grain_count(), layout.size()))
                    .transpose()?;
                Flow::Video { source, layout, color: VideoColor::new(&format), grains }
            }
            AcceptedFlow::Audio { channel_count, block_size } => {
                let source = AudioSource::open(self.instance.clone(), &self.flow_id, block_size)?;
                check_definition(&self.instance.flow_definition(&self.flow_id)?, channel_count)?;
                Flow::Audio(source)
            }
            AcceptedFlow::Packets(video) => Flow::Packets(PacketSource::open(self.instance, &self.flow_id, &video)?),
        };
        Ok(OpenFlow { connection: Connection { flow_id: self.flow_id, flow }, destination: self.destination })
    }
}

/// An open flow that no loop uses yet.
pub struct OpenFlow {
    connection: Connection,
    destination: Destination,
}

impl OpenFlow {
    pub(crate) fn pass(self) {
        self.destination.send(Some(self.connection));
    }

    /// Blocks. In contrast to dropping it, this does not delay the GPU work of running loops.
    pub fn release(self) {
        self.connection.release();
    }
}

/// The flows of an input that its loop does not use anymore.
pub struct OldFlows(Arc<Exchange<Option<Connection>>>);

impl OldFlows {
    /// Blocks, because it removes the registration with CUDA.
    pub fn release(&self) {
        self.0.collect_with(|connection| {
            if let Some(connection) = connection {
                connection.release();
            }
        });
    }
}

pub(crate) fn video_input(
    name: &str,
    accepts: Accepts,
    select: Select,
    gpu: Option<i32>,
) -> Result<(Input, Connector)> {
    let size = accepts.max_size()?;
    let memory = gpu.map(|gpu| UploadTarget::new(gpu, size)).transpose()?;
    Ok(input(name, select, Kind::Video { memory }, AcceptedFlow::Video { accepts, gpu }))
}

pub(crate) fn audio_input(name: &str, channel_count: u32, block_size: u32) -> (Input, Connector) {
    input(name, Select::At, Kind::Audio(FadeIn::default()), AcceptedFlow::Audio { channel_count, block_size })
}

/// For a processor on the GPU, the memory is registered with CUDA.
pub(crate) fn packet_input(name: &str, video: &CodedVideo, gpu: Option<i32>) -> Result<(Input, Connector)> {
    let memory = FrameMemory::new(video.max_size, gpu)?;
    Ok(input(name, Select::At, Kind::Packets(memory), AcceptedFlow::Packets(*video)))
}

fn input(name: &str, select: Select, kind: Kind, accepts: AcceptedFlow) -> (Input, Connector) {
    let exchange = Arc::<Exchange<Option<Connection>>>::default();
    let input = Input { name: name.into(), select, kind, connection: None, exchange: exchange.clone() };
    (input, Connector { name: name.into(), accepts, exchange })
}
