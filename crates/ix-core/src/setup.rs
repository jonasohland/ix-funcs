//! The declaration of the inputs, outputs and loops of a media function.

use std::sync::Arc;

use ix_proto::{InvalidField, ToNative};
use prost::{Message, Name};

use crate::{
    Assets, Error, Raw, Result, Tables, Tick,
    assets::{Asset, AssetDefinition, AssetId, AssetSender, Need, assets},
    follow::{FollowLoop, Resources, Run},
    gpu::Stream,
    input::{Connector, VideoInput, video_input},
    mxl::Instance,
    output::VideoOutput,
    processor::{Processor, Slot, Slots},
    running::{Event, Running},
    schedule::{Schedule, ScheduleLink},
    tables::{Table, TableDefinition, TableId, TableSender, tables},
    video::{Accepts, Location, VideoFormat},
    wait::ThreadCounter,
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

/// One processor with its inputs and outputs, in the order that the processor declares.
pub struct Loop<Prepare, Process> {
    pub inputs: Vec<InputId>,
    pub outputs: Vec<OutputId>,
    pub tables: Vec<TableId>,
    pub assets: Vec<AssetId>,
    /// Calculates the values for the processor in each tick. Does not block or allocate memory.
    pub prepare: Prepare,
    pub process: Process,
}

pub(crate) struct LoopParts<Params> {
    pub runner: Box<dyn Run<Params>>,
    pub counter: ThreadCounter,
    pub schedule: Arc<ScheduleLink<Params>>,
    pub tables: TableSender,
    pub assets: Vec<AssetSender>,
}

pub struct Setup<Params> {
    context: Context,
    /// An input or output is taken by its loop.
    inputs: Vec<Option<VideoInput>>,
    outputs: Vec<Option<VideoOutput>>,
    output_names: Vec<String>,
    /// With the index of the loop.
    connectors: Vec<(Connector, Option<usize>)>,
    /// With whether a loop uses the table.
    tables: Vec<(Arc<TableDefinition>, bool)>,
    /// With whether a loop uses the slot.
    assets: Vec<(Arc<AssetDefinition>, bool)>,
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

    /// `Row` is the message of a row. Each of its fields needs a default, which the row has until the
    /// control plane sends it. `check` checks rules that depend on several fields of a row or on the
    /// config, and its paths start in the row. Several loops can use the same table.
    pub fn table<Row>(
        &mut self,
        name: &str,
        row_count: u32,
        check: impl Fn(&Row::Native) -> Result<(), InvalidField> + Send + Sync + 'static,
    ) -> Result<Table<Row::Native>>
    where
        Row: Message + Default + ToNative<Native: 'static>,
    {
        if self.tables.iter().any(|(definition, _)| definition.name == name) {
            return error(format!("there are two tables {name}"));
        }
        self.tables.push((Arc::new(TableDefinition::new::<Row>(name, row_count, check)?), false));
        Ok(Table::new(TableId(self.tables.len() - 1)))
    }

    fn add_asset<T>(&mut self, definition: AssetDefinition) -> Result<Asset<T>> {
        if self.assets.iter().any(|(known, _)| known.name == definition.name) {
            return error(format!("there are two asset slots {}", definition.name));
        }
        self.assets.push((Arc::new(definition), false));
        Ok(Asset::new(AssetId(self.assets.len() - 1)))
    }

    /// A slot for raw data, which the message `Info` describes. `size` returns the number of bytes that
    /// the data must have for a description. Slots on the GPU are not implemented.
    pub fn asset<Info>(
        &mut self,
        name: &str,
        location: Location,
        max_size: usize,
        need: Need,
        size: impl Fn(&Info::Native) -> u64 + Send + Sync + 'static,
    ) -> Result<Asset<Raw<Info::Native>>>
    where
        Info: Name + Default + ToNative<Native: Send + 'static>,
    {
        self.add_asset(AssetDefinition::raw::<Info>(name, location, max_size, need, size)?)
    }

    /// A slot for objects that `load` creates from the data. `load` is called on another thread than the
    /// loop, so it can take a long time and allocate memory. A processor in C++ does not get the object, see
    /// `asset_converted`.
    pub fn asset_object<T: Send + 'static>(
        &mut self,
        name: &str,
        max_size: usize,
        need: Need,
        load: impl Fn(&[u8]) -> Result<T, InvalidField> + Send + Sync + 'static,
    ) -> Result<Asset<T>> {
        self.add_asset(AssetDefinition::object(name, max_size, need, load)?)
    }

    /// A slot for data that `load` converts for a processor in C++, for example a font to a glyph atlas.
    /// `Info` is a generated C struct, which describes the converted data. The processor declares the slot
    /// like one for raw data. `max_size` is the limit for the data from the control plane, so `load` must
    /// limit the size of its result. It is called on the same thread as for `asset_object`.
    pub fn asset_converted<Info: Copy + Send + 'static>(
        &mut self,
        name: &str,
        max_size: usize,
        need: Need,
        load: impl Fn(&[u8]) -> Result<Raw<Info>, InvalidField> + Send + Sync + 'static,
    ) -> Result<Asset<Raw<Info>>> {
        self.add_asset(AssetDefinition::converted(name, max_size, need, load)?)
    }

    /// A slot for encoded messages of the type `M`, which are converted to the C struct. `check` checks
    /// rules that depend on several fields or on the config, and its paths start in the message.
    pub fn asset_message<M>(
        &mut self,
        name: &str,
        max_size: usize,
        need: Need,
        check: impl Fn(&M::Native) -> Result<(), InvalidField> + Send + Sync + 'static,
    ) -> Result<Asset<M::Native>>
    where
        M: Message + Default + ToNative<Native: Send + 'static>,
    {
        self.add_asset(AssetDefinition::message::<M>(name, max_size, need, check)?)
    }

    /// Declares a loop that runs for each grain of the input `followed`.
    pub fn follow<Values, Prepare, Process>(
        &mut self,
        followed: InputId,
        declaration: Loop<Prepare, Process>,
    ) -> Result<()>
    where
        Values: 'static,
        Prepare: FnMut(Tick, &Params, &Tables, &Assets) -> Values + Send + 'static,
        Process: Processor<Params, Values> + 'static,
    {
        let [input] = &declaration.inputs[..] else {
            return Err(Error::Unsupported("loops with several inputs are not implemented".into()));
        };
        if input.0 != followed.0 {
            return error("the loop does not have the input that it follows");
        }
        if declaration.outputs.is_empty() {
            return Err(Error::Unsupported("loops without an output are not implemented".into()));
        }
        let input = self.take_input(*input)?;
        let outputs = self.take_outputs(&declaration.outputs)?;
        let table_definitions = self.use_tables(&declaration.tables)?;
        let asset_definitions = self.use_assets(&declaration.assets)?;
        let slots = Slots {
            inputs: vec![Slot { name: input.name.clone(), location: input.location }],
            outputs: outputs.iter().map(|o| Slot { name: o.name.clone(), location: o.location }).collect(),
            tables: table_definitions.iter().map(|(_, definition)| definition.slot()).collect(),
            assets: asset_definitions.iter().filter_map(|(_, definition)| definition.slot()).collect(),
        };
        if let Some(declared) = declaration.process.slots()
            && declared != slots
        {
            return error(format!("the processor has {declared:?}, but the loop has {slots:?}"));
        }

        let counter = ThreadCounter::default();
        let uses_gpu = slots.inputs.iter().chain(&slots.outputs).any(|slot| slot.location == Location::Gpu);
        let stream = if uses_gpu { Some(Stream::new(self.gpu()?, counter.shared())?) } else { None };
        let schedule = Arc::<ScheduleLink<Params>>::default();
        let (table_sender, tables) = tables(table_definitions);
        let (asset_senders, assets) = assets(asset_definitions);
        let mxl = self.context.mxl.clone();
        let resources = Resources { stream, input, outputs, schedule: schedule.clone(), tables, assets, mxl };
        self.connectors[followed.0].1 = Some(self.loops.len());
        self.loops.push(LoopParts {
            runner: Box::new(FollowLoop::new(declaration.prepare, declaration.process, resources)),
            counter,
            schedule,
            tables: table_sender,
            assets: asset_senders,
        });
        Ok(())
    }

    fn take_input(&mut self, id: InputId) -> Result<VideoInput> {
        match self.inputs[id.0].take() {
            Some(input) => Ok(input),
            None => error(format!("the input {} belongs to two loops", self.connectors[id.0].0.name)),
        }
    }

    fn take_outputs(&mut self, ids: &[OutputId]) -> Result<Vec<VideoOutput>> {
        let mut outputs = Vec::with_capacity(ids.len());
        for id in ids {
            match self.outputs[id.0].take() {
                Some(output) => outputs.push(output),
                None => return error(format!("the output {} is used twice", self.output_names[id.0])),
            }
        }
        Ok(outputs)
    }

    fn use_tables(&mut self, ids: &[TableId]) -> Result<Vec<(TableId, Arc<TableDefinition>)>> {
        let mut definitions = Vec::with_capacity(ids.len());
        for (position, &id) in ids.iter().enumerate() {
            let (definition, used) = &mut self.tables[id.0];
            if ids[..position].contains(&id) {
                return error(format!("the loop has the table {} twice", definition.name));
            }
            *used = true;
            definitions.push((id, definition.clone()));
        }
        Ok(definitions)
    }

    fn use_assets(&mut self, ids: &[AssetId]) -> Result<Vec<(AssetId, Arc<AssetDefinition>)>> {
        let mut definitions = Vec::with_capacity(ids.len());
        for &id in ids {
            let (definition, used) = &mut self.assets[id.0];
            if std::mem::replace(used, true) {
                return error(format!("the asset slot {} is used twice", definition.name));
            }
            definitions.push((id, definition.clone()));
        }
        Ok(definitions)
    }

    fn check_complete(&self) -> Result<()> {
        if let Some(input) = self.inputs.iter().flatten().next() {
            return error(format!("the input {} belongs to no loop", input.name));
        }
        if let Some(output) = self.outputs.iter().flatten().next() {
            return error(format!("the output {} belongs to no loop", output.name));
        }
        if let Some((table, _)) = self.tables.iter().find(|(_, used)| !used) {
            return error(format!("the table {} belongs to no loop", table.name));
        }
        if let Some((asset, _)) = self.assets.iter().find(|(_, used)| !used) {
            return error(format!("the asset slot {} belongs to no loop", asset.name));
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
        let tables = self.tables.into_iter().map(|(definition, _)| definition).collect();
        Running::start(self.context.mxl, connectors, tables, self.loops, schedule, Arc::new(events))
    }
}
