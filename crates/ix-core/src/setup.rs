//! The declaration of the inputs, outputs and loops of a media function.

mod data;
mod follow;

use std::sync::Arc;

use self::data::Declared;
pub use self::follow::Loop;
pub(crate) use self::follow::LoopParts;
use crate::{
    Error, Result,
    assets::{AssetDefinition, AssetSender},
    input::{Connector, VideoInput, video_input},
    mxl::Instance,
    output::VideoOutput,
    running::{Event, Running},
    schedule::Schedule,
    tables::{Master, TableDefinition, TableSender},
    video::{Accepts, Location, VideoFormat},
};

/// Refers to an input of the same `Setup`.
#[derive(Clone, Copy, Debug)]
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
}

pub struct Setup<Params> {
    context: Context,
    /// An input or output is taken by its loop.
    inputs: Vec<Option<VideoInput>>,
    outputs: Vec<Option<VideoOutput>>,
    output_names: Vec<String>,
    /// With the index of the loop.
    connectors: Vec<(Connector, Option<usize>)>,
    tables: Vec<Declared<TableDefinition>>,
    assets: Vec<Declared<AssetDefinition>>,
    table_senders: Vec<TableSender>,
    asset_senders: Vec<AssetSender>,
    loops: Vec<LoopParts<Params>>,
}

fn error<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Setup(message.into()))
}

impl<Params: Clone + Send + 'static> Setup<Params> {
    pub fn new(context: Context) -> Self {
        Self {
            context,
            inputs: Vec::new(),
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
        if self.connectors.iter().any(|(connector, _)| connector.name == name) {
            return error(format!("there are two inputs {name}"));
        }
        let (input, connector) = video_input(name, location, accepts, self.gpu_for(location)?)?;
        self.inputs.push(Some(input));
        self.connectors.push((connector, None));
        Ok(InputId(self.inputs.len() - 1))
    }

    /// Creates the output flow.
    pub fn video_output(&mut self, name: &str, location: Location, format: &VideoFormat) -> Result<OutputId> {
        if self.output_names.iter().any(|known| known == name) {
            return error(format!("there are two outputs {name}"));
        }
        let Context { mxl, name: instance, outputs, .. } = &self.context;
        let Some((_, flow_id)) = outputs.iter().find(|(output, _)| output == name) else {
            return error(format!("the output {name} has no flow ID"));
        };
        let gpu = self.gpu_for(location)?;
        self.outputs.push(Some(VideoOutput::new(mxl.clone(), instance, name, flow_id, format, gpu)?));
        self.output_names.push(name.into());
        Ok(OutputId(self.outputs.len() - 1))
    }

    fn check_complete(&self) -> Result<()> {
        if let Some(input) = self.inputs.iter().flatten().next() {
            return error(format!("the input {} belongs to no loop", input.name));
        }
        if let Some(output) = self.outputs.iter().flatten().next() {
            return error(format!("the output {} belongs to no loop", output.name));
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
        let connectors = self
            .connectors
            .into_iter()
            .map(|(connector, position)| (connector, position.expect("each input belongs to a loop")))
            .collect();
        let definitions = self.tables.into_iter().map(|table| table.definition).collect();
        let tables = Master::new(definitions, self.table_senders);
        Running::start(self.context.mxl, connectors, tables, self.asset_senders, self.loops, schedule, Arc::new(events))
    }
}
