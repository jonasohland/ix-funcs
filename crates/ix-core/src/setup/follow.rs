use std::sync::Arc;

use super::{DeclaredInput, DeclaredOutput, InputId, OutputId, Setup, error};
use crate::{
    AssetId, Assets, Error, Result, TableId, Tables, Tick,
    assets::assets,
    audio::{AudioBuffer, check_block_size},
    follow::FollowLoop,
    gpu::{Stream, Uploads},
    input::{Connector, Input, Select, audio_input},
    output::{AudioOutput, Output},
    processor::{Media, Processor, Slots},
    schedule::ScheduleLink,
    tables::tables,
    video::{Frame, Location},
    wait::ThreadCounter,
    work::{Run, Work},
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

/// The other side of a loop.
pub(super) struct Link<Params> {
    pub connectors: Vec<Connector>,
    counter: ThreadCounter,
    schedule: Arc<ScheduleLink<Params>>,
}

/// What a loop gets from the declarations of its slots.
pub(super) struct Parts<Params, Process> {
    /// With their memory.
    pub inputs: Vec<(Input, Media)>,
    pub work: Work<Params, Process>,
    pub link: Link<Params>,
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
            return Err(Error::Unsupported("a loop with several inputs must be declared with timeline".into()));
        };
        if input.0 != followed.0 {
            return error("the loop does not have the input that it follows");
        }
        if let Some(DeclaredInput::Video(declared)) = &self.inputs[input.0]
            && declared.0.select == Select::Latest
        {
            let name = &self.input_names[input.0];
            return error(format!("the input {name} has Select::Latest, so the loop must be declared with timeline"));
        }
        let Loop { inputs, outputs, tables, assets, prepare, process } = declaration;
        let mut parts = self.take_parts(&inputs, &outputs, (&tables, &assets), process, block_size)?;
        let (input, media) = parts.inputs.pop().expect("the loop has one input");
        self.push_loop(Box::new(FollowLoop::new(prepare, parts.work, input, media)), parts.link);
        Ok(())
    }

    pub(super) fn take_parts<Values, Process: Processor<Params, Values>>(
        &mut self,
        input_ids: &[InputId],
        output_ids: &[OutputId],
        (table_ids, asset_ids): (&[TableId], &[AssetId]),
        process: Process,
        block_size: Option<u32>,
    ) -> Result<Parts<Params, Process>> {
        if output_ids.is_empty() {
            return Err(Error::Unsupported("loops without an output are not implemented".into()));
        }
        let (mut inputs, mut connectors) = (Vec::with_capacity(input_ids.len()), Vec::with_capacity(input_ids.len()));
        for id in input_ids {
            let (input, connector, media) = self.take_input(*id, block_size)?;
            inputs.push((input, media));
            connectors.push(connector);
        }
        let outputs = self.take_outputs(output_ids, block_size)?;
        let table_definitions = self.use_tables(table_ids)?;
        let asset_definitions = self.use_assets(asset_ids)?;
        let slots = Slots {
            inputs: inputs.iter().map(|(input, _)| input.slot()).collect(),
            outputs: outputs.0.iter().map(Output::slot).collect(),
            tables: table_definitions.iter().map(|(_, definition)| definition.slot()).collect(),
            assets: asset_definitions.iter().filter_map(|(_, definition)| definition.slot()).collect(),
        };
        if let Some(declared) = process.slots()
            && declared != slots
        {
            return error(format!("the processor has {declared:?}, but the loop has {slots:?}"));
        }

        let counter = ThreadCounter::default();
        let uses_gpu = slots.inputs.iter().chain(&slots.outputs).any(|slot| slot.location == Location::Gpu);
        let stream = if uses_gpu { Some(Stream::new(self.gpu()?, counter.shared())?) } else { None };
        let uploads = if uses_gpu { Some(Uploads::new(self.gpu()?, counter.shared())?) } else { None };
        let schedule = Arc::<ScheduleLink<Params>>::default();
        let (table_sender, tables) = tables(table_definitions, counter.clone());
        let (asset_senders, assets) = assets(asset_definitions, &counter);
        self.table_senders.push(table_sender);
        self.asset_senders.extend(asset_senders);
        let mxl = self.context.mxl.clone();
        let work = Work::new((stream, uploads), process, outputs, schedule.clone(), (tables, assets), mxl);
        Ok(Parts { inputs, work, link: Link { connectors, counter, schedule } })
    }

    pub(super) fn push_loop(&mut self, runner: Box<dyn Run<Params>>, link: Link<Params>) {
        let Link { connectors, counter, schedule } = link;
        let position = self.loops.len();
        self.connectors.extend(connectors.into_iter().map(|connector| (connector, position)));
        self.loops.push(LoopParts { runner, counter, schedule });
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
