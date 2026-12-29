//! The declaration of the inputs, outputs and loops of a media function.

mod data;
mod follow;
mod parts;
mod timeline;

use std::{sync::Arc, time::Duration};

use self::data::Declared;
pub use self::parts::Loop;
pub(crate) use self::parts::LoopParts;
use crate::{
    Error, Result,
    assets::{AssetDefinition, AssetSender},
    deadline::DeadlineOffset,
    input::{Connector, Input, Select, packet_input, video_input},
    mxl::Instance,
    output::VideoOutput,
    packets::{CodedVideo, PacketOutput},
    running::{Event, Links, Running},
    schedule::Schedule,
    tables::{Master, TableDefinition, TableSender},
    video::{Accepts, Location, VideoFormat},
};

/// Refers to an input of the same `Setup`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputId(usize);

/// Refers to an output of the same `Setup`.
#[derive(Clone, Copy, Debug)]
pub struct OutputId(usize);

/// What an instance gets from outside, in addition to its config.
pub struct Context {
    pub mxl: Arc<Instance>,
    /// Is part of the group hint of the output flows.
    pub name: String,
    pub gpu: Option<i32>,
    /// The name and the flow ID of each output.
    pub outputs: Vec<(String, String)>,
    /// The time between a tick of a `timeline` loop and the deadline for its inputs. It must cover the latency
    /// of all functions upstream. An `adaptive` loop selects a time up to this one.
    pub deadline_offset: Duration,
}

enum DeclaredInput {
    Video(Box<(Input, Connector)>),
    Audio { channel_count: u32 },
    Packets(Box<(Input, Connector)>),
}

enum DeclaredOutput {
    Video(Box<VideoOutput>),
    /// The flow is created with the loop, because it needs the block size.
    Audio {
        flow_id: String,
        channel_count: u32,
    },
    Packets(PacketOutput),
}

pub struct Setup<Params> {
    context: Context,
    deadline_offset: DeadlineOffset,
    /// An input or output is taken by its loop.
    inputs: Vec<Option<DeclaredInput>>,
    input_names: Vec<String>,
    outputs: Vec<Option<DeclaredOutput>>,
    output_names: Vec<String>,
    /// With the index of the loop.
    connectors: Vec<(Connector, usize)>,
    tables: Vec<Declared<TableDefinition>>,
    assets: Vec<Declared<AssetDefinition>>,
    table_senders: Vec<TableSender>,
    asset_senders: Vec<AssetSender>,
    loops: Vec<LoopParts<Params>>,
}

fn error<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Setup(message.into()))
}

fn check_channel_count(name: &str, channel_count: u32) -> Result<()> {
    if channel_count == 0 {
        return error(format!("{name} has no channels"));
    }
    Ok(())
}

impl<Params: Clone + Send + 'static> Setup<Params> {
    pub fn new(context: Context) -> Self {
        Self {
            deadline_offset: DeadlineOffset::new(context.deadline_offset),
            context,
            inputs: Vec::new(),
            input_names: Vec::new(),
            outputs: Vec::new(),
            output_names: Vec::new(),
            connectors: Vec::new(),
            tables: Vec::new(),
            assets: Vec::new(),
            table_senders: Vec::new(),
            asset_senders: Vec::new(),
            loops: Vec::new(),
        }
    }

    /// The GPU of the instance.
    pub fn gpu(&self) -> Result<i32> {
        self.context.gpu.ok_or_else(|| Error::Setup("the instance has no GPU".into()))
    }

    fn gpu_for(&self, location: Location) -> Result<Option<i32>> {
        match location {
            Location::Host => Ok(None),
            Location::Gpu => self.gpu().map(Some),
        }
    }

    /// The input is not connected to a flow until `Running::connect` is called.
    pub fn video_input(&mut self, name: &str, location: Location, accepts: Accepts) -> Result<InputId> {
        self.video_input_with(name, location, accepts, Select::At)
    }

    /// The same as `video_input`, with another selection of the grains. An input with `Select::Latest` must
    /// belong to a `timeline` or `adaptive` loop.
    pub fn video_input_with(
        &mut self,
        name: &str,
        location: Location,
        accepts: Accepts,
        select: Select,
    ) -> Result<InputId> {
        self.check_input_name(name)?;
        let gpu = self.gpu_for(location)?;
        let input = video_input(name, accepts, select, gpu)?;
        Ok(self.add_input(name, DeclaredInput::Video(Box::new(input))))
    }

    /// Declares an input for flows with this number of channels. It belongs to a loop with
    /// `follow_blocks`.
    pub fn audio_input(&mut self, name: &str, channel_count: u32) -> Result<InputId> {
        self.check_input_name(name)?;
        check_channel_count(name, channel_count)?;
        Ok(self.add_input(name, DeclaredInput::Audio { channel_count }))
    }

    /// Declares an input for packet flows with coded video of this format, media type and maximum size. It belongs to
    /// a loop with `follow`. Each frame is one tick, and its slot has data on the host. For a processor on the GPU,
    /// the memory for the frame is registered with CUDA.
    pub fn packet_input(&mut self, name: &str, processor: Location, video: &CodedVideo) -> Result<InputId> {
        self.check_input_name(name)?;
        let input = packet_input(name, video, self.gpu_for(processor)?)?;
        Ok(self.add_input(name, DeclaredInput::Packets(Box::new(input))))
    }

    fn check_input_name(&self, name: &str) -> Result<()> {
        if self.input_names.iter().any(|known| known == name) {
            return error(format!("there are two inputs {name}"));
        }
        Ok(())
    }

    fn add_input(&mut self, name: &str, input: DeclaredInput) -> InputId {
        self.inputs.push(Some(input));
        self.input_names.push(name.into());
        InputId(self.inputs.len() - 1)
    }

    /// Creates the output flow.
    pub fn video_output(&mut self, name: &str, location: Location, format: &VideoFormat) -> Result<OutputId> {
        let flow_id = self.new_output(name)?;
        let gpu = self.gpu_for(location)?;
        let Context { mxl, name: instance, .. } = &self.context;
        let output = VideoOutput::new(mxl.clone(), instance, name, &flow_id, format, gpu)?;
        Ok(self.add_output(name, DeclaredOutput::Video(Box::new(output))))
    }

    /// Declares an output flow. `follow_blocks` creates it.
    pub fn audio_output(&mut self, name: &str, channel_count: u32) -> Result<OutputId> {
        let flow_id = self.new_output(name)?;
        check_channel_count(name, channel_count)?;
        Ok(self.add_output(name, DeclaredOutput::Audio { flow_id, channel_count }))
    }

    /// Creates a packet flow for coded video. The processor writes one complete frame in each tick, and its slot
    /// has data on the host. For a processor on the GPU, the memory for the frame is registered with CUDA.
    pub fn packet_output(&mut self, name: &str, processor: Location, video: &CodedVideo) -> Result<OutputId> {
        let flow_id = self.new_output(name)?;
        let gpu = self.gpu_for(processor)?;
        let Context { mxl, name: instance, .. } = &self.context;
        let output = PacketOutput::new(mxl.domain(), instance, name, &flow_id, video, gpu)?;
        Ok(self.add_output(name, DeclaredOutput::Packets(output)))
    }

    /// Returns the flow ID.
    fn new_output(&self, name: &str) -> Result<String> {
        if self.output_names.iter().any(|known| known == name) {
            return error(format!("there are two outputs {name}"));
        }
        match self.context.outputs.iter().find(|(output, _)| output == name) {
            Some((_, flow_id)) => Ok(flow_id.clone()),
            None => error(format!("the output {name} has no flow ID")),
        }
    }

    fn add_output(&mut self, name: &str, output: DeclaredOutput) -> OutputId {
        self.outputs.push(Some(output));
        self.output_names.push(name.into());
        OutputId(self.outputs.len() - 1)
    }

    fn check_complete(&self) -> Result<()> {
        let has_loop = |input: &String| self.connectors.iter().any(|(connector, _)| connector.name == *input);
        if let Some(name) = self.input_names.iter().find(|name| !has_loop(name)) {
            return error(format!("the input {name} belongs to no loop"));
        }
        if let Some(position) = self.outputs.iter().position(Option::is_some) {
            return error(format!("the output {} belongs to no loop", self.output_names[position]));
        }
        if let Some(table) = self.tables.iter().find(|table| !table.used) {
            return error(format!("the table {} belongs to no loop", table.definition.name));
        }
        if let Some(asset) = self.assets.iter().find(|asset| !asset.used) {
            return error(format!("the asset slot {} belongs to no loop", asset.definition.name));
        }
        if let Some((name, _)) = self.context.outputs.iter().find(|(name, _)| !self.output_names.contains(name)) {
            return error(format!("the function has no output {name}"));
        }
        Ok(())
    }

    /// Starts one thread for each loop. The loops call `events`, so it must not block.
    pub fn start(
        self,
        schedule: Schedule<Params>,
        events: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Running<Params>> {
        self.check_complete()?;
        let definitions = self.tables.into_iter().map(|table| table.definition).collect();
        let tables = Master::new(definitions, self.table_senders);
        let links = Links {
            connectors: self.connectors,
            tables,
            assets: self.asset_senders,
            deadline_offset: self.deadline_offset,
        };
        Running::start(self.context.mxl, links, self.loops, schedule, Arc::new(events))
    }
}
