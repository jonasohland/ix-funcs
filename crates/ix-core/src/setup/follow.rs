use std::sync::Arc;

use super::{DeclaredInput, DeclaredOutput, InputId, OutputId, Setup, error};
use crate::{
    AssetId, Assets, Error, Result, TableId, Tables, Tick,
    assets::assets,
    audio::{AudioBuffer, check_block_size},
    follow::{FollowLoop, Resources, Run},
    gpu::Stream,
    input::{Connector, Input, audio_input},
    output::{AudioOutput, Output},
    processor::{Media, Processor, Slots},
    schedule::ScheduleLink,
    tables::tables,
    video::{Frame, Location},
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
    /// Declares a loop that runs for each grain of the video input `followed`.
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
        self.add_loop(followed, None, declaration)
    }

    /// Declares a loop that runs for each block of the audio input `followed`. All inputs and outputs have
    /// audio. The index of a tick is the number of the block, counted from the TAI epoch. `block_size` is
    /// the number of samples, see `check_block_size`.
    pub fn follow_blocks<Values, Prepare, Process>(
        &mut self,
        followed: InputId,
        block_size: u32,
        declaration: Loop<Prepare, Process>,
    ) -> Result<()>
    where
        Values: 'static,
        Prepare: FnMut(Tick, &Params, &Tables, &Assets) -> Values + Send + 'static,
        Process: Processor<Params, Values> + 'static,
    {
        check_block_size(block_size, "block_size").map_err(|error| Error::Setup(error.to_string()))?;
        self.add_loop(followed, Some(block_size), declaration)
    }

    /// `block_size` is empty for a loop with video.
    fn add_loop<Values, Prepare, Process>(
        &mut self,
        followed: InputId,
        block_size: Option<u32>,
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
        let (input, connector, input_media) = self.take_input(*input, block_size)?;
        let (outputs, output_media) = self.take_outputs(&declaration.outputs, block_size)?;
        let table_definitions = self.use_tables(&declaration.tables)?;
        let asset_definitions = self.use_assets(&declaration.assets)?;
        let slots = Slots {
            inputs: vec![input.slot()],
            outputs: outputs.iter().map(Output::slot).collect(),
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
        let schedule_link = schedule.clone();
        let resources = Resources {
            stream,
            input,
            input_media,
            outputs,
            output_media,
            schedule: schedule_link,
            tables,
            assets,
            mxl,
        };
        self.connectors.push((connector, self.loops.len()));
        self.loops.push(LoopParts {
            runner: Box::new(FollowLoop::new(declaration.prepare, declaration.process, resources)),
            counter,
            schedule,
        });
        Ok(())
    }

    /// Returns the input and its memory.
    fn take_input(&mut self, id: InputId, block_size: Option<u32>) -> Result<(Input, Connector, Media)> {
        let name = &self.input_names[id.0];
        match (self.inputs[id.0].take(), block_size) {
            (Some(DeclaredInput::Video(declared)), None) => {
                let (input, connector) = *declared;
                let media = Media::Video(Frame::empty(input.slot().location));
                Ok((input, connector, media))
            }
            (Some(DeclaredInput::Audio { channel_count }), Some(size)) => {
                let (input, connector) = audio_input(name, channel_count, size);
                Ok((input, connector, Media::Audio(AudioBuffer::new(channel_count, size))))
            }
            (Some(declared), _) => {
                self.inputs[id.0] = Some(declared);
                wrong_media("input", name, block_size)
            }
            (None, _) => error(format!("the input {name} belongs to two loops")),
        }
    }

    /// Returns the outputs and the memory of each one.
    fn take_outputs(&mut self, ids: &[OutputId], block_size: Option<u32>) -> Result<(Vec<Output>, Vec<Media>)> {
        let (mut outputs, mut media) = (Vec::with_capacity(ids.len()), Vec::with_capacity(ids.len()));
        for id in ids {
            let name = &self.output_names[id.0];
            match (self.outputs[id.0].take(), block_size) {
                (Some(DeclaredOutput::Video(output)), None) => {
                    let output = Output::Video(*output);
                    media.push(Media::Video(Frame::empty(output.slot().location)));
                    outputs.push(output);
                }
                (Some(DeclaredOutput::Audio { flow_id, channel_count }), Some(size)) => {
                    let (mxl, instance) = (self.context.mxl.clone(), &self.context.name);
                    let output = AudioOutput::new(mxl, instance, name, &flow_id, channel_count, size)?;
                    media.push(Media::Audio(AudioBuffer::new(channel_count, size)));
                    outputs.push(Output::Audio(output));
                }
                (Some(_), _) => return wrong_media("output", name, block_size),
                (None, _) => return error(format!("the output {name} is used twice")),
            }
        }
        Ok((outputs, media))
    }
}

fn wrong_media<T>(kind: &str, name: &str, block_size: Option<u32>) -> Result<T> {
    error(match block_size {
        Some(_) => format!("the {kind} {name} has no audio, but the loop has blocks"),
        None => format!("the {kind} {name} has audio, so the loop must be declared with follow_blocks"),
    })
}
