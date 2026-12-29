use std::sync::Arc;

use super::{DeclaredInput, DeclaredOutput, InputId, OutputId, Setup, error};
use crate::{
    AssetId, Error, Result, TableId,
    assets::assets,
    audio::AudioBuffer,
    gpu::{Stream, Uploads},
    input::{Connector, Input, audio_input},
    output::{AudioOutput, Output},
    processor::{DataBuffer, Media, Processor, Slots},
    runner::Run,
    schedule::ScheduleLink,
    tables::tables,
    video::{Frame, Location},
    wait::ThreadCounter,
    work::Work,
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
            (Some(DeclaredInput::Packets(declared)), None) => {
                let (input, connector) = *declared;
                Ok((input, connector, Media::Data(DataBuffer::EMPTY)))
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
                (Some(DeclaredOutput::Packets(mut output)), None) => {
                    media.push(Media::Data(output.open()));
                    outputs.push(Output::Packets(output));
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
