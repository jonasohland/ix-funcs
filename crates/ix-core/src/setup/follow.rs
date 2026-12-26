use std::sync::Arc;

use super::{InputId, OutputId, Setup, error};
use crate::{
    AssetId, Assets, Error, Result, TableId, Tables, Tick,
    assets::assets,
    follow::{FollowLoop, Resources, Run},
    gpu::Stream,
    input::VideoInput,
    output::VideoOutput,
    processor::{Processor, Slot, Slots},
    schedule::ScheduleLink,
    tables::tables,
    video::Location,
    wait::ThreadCounter,
};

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
}

impl<Params: Clone + Send + 'static> Setup<Params> {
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
        let (table_sender, tables) = tables(table_definitions, counter.clone());
        let (asset_senders, assets) = assets(asset_definitions, &counter);
        self.table_senders.push(table_sender);
        self.asset_senders.extend(asset_senders);
        let mxl = self.context.mxl.clone();
        let resources = Resources { stream, input, outputs, schedule: schedule.clone(), tables, assets, mxl };
        self.connectors[followed.0].1 = Some(self.loops.len());
        self.loops.push(LoopParts {
            runner: Box::new(FollowLoop::new(declaration.prepare, declaration.process, resources)),
            counter,
            schedule,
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
}
