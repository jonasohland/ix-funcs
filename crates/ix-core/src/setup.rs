//! The declaration of the inputs, outputs and loops of a media function.

use std::sync::Arc;

use crate::{
    Error, Result, Tick,
    exchange::Exchange,
    follow::{FollowLoop, Run},
    gpu::Stream,
    input::{Connector, VideoInput, video_input},
    mxl::Instance,
    output::VideoOutput,
    processor::{Processor, Slot, Slots},
    running::{Event, Running},
    schedule::Schedule,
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
    /// Calculates the values for the processor in each tick. Does not block or allocate memory.
    pub prepare: Prepare,
    pub process: Process,
}

pub(crate) struct LoopParts<Params> {
    pub runner: Box<dyn Run<Params>>,
    pub counter: ThreadCounter,
    pub schedule: Arc<Exchange<Schedule<Params>>>,
}

pub struct Setup<Params> {
    context: Context,
    /// An input or output is taken by its loop.
    inputs: Vec<Option<VideoInput>>,
    outputs: Vec<Option<VideoOutput>>,
    output_names: Vec<String>,
    /// With the index of the loop.
    connectors: Vec<(Connector, Option<usize>)>,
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

    /// Declares a loop that runs for each grain of the input `followed`.
    pub fn follow<Values, Prepare, Process>(
        &mut self,
        followed: InputId,
        declaration: Loop<Prepare, Process>,
    ) -> Result<()>
    where
        Values: 'static,
        Prepare: FnMut(Tick, &Params) -> Values + Send + 'static,
        Process: Processor<Params, Values> + 'static,
    {
        let [input] = declaration.inputs[..] else {
            return Err(Error::Unsupported("loops with several inputs are not implemented".into()));
        };
        if input.0 != followed.0 {
            return error("the loop does not have the input that it follows");
        }
        if declaration.outputs.is_empty() {
            return Err(Error::Unsupported("loops without an output are not implemented".into()));
        }
        let Some(input) = self.inputs[input.0].take() else {
            return error(format!("the input {} belongs to two loops", self.connectors[input.0].0.name));
        };
        let mut outputs = Vec::with_capacity(declaration.outputs.len());
        for output in &declaration.outputs {
            match self.outputs[output.0].take() {
                Some(output) => outputs.push(output),
                None => return error(format!("the output {} is used twice", self.output_names[output.0])),
            }
        }

        let slots = Slots {
            inputs: vec![Slot { name: input.name.clone(), location: input.location }],
            outputs: outputs.iter().map(|o| Slot { name: o.name.clone(), location: o.location }).collect(),
        };
        if let Some(declared) = declaration.process.slots()
            && declared != slots
        {
            return error(format!("the processor has {declared:?}, but the loop has {slots:?}"));
        }

        let counter = ThreadCounter::default();
        let uses_gpu = slots.inputs.iter().chain(&slots.outputs).any(|slot| slot.location == Location::Gpu);
        let stream = if uses_gpu { Some(Stream::new(self.gpu()?, counter.shared())?) } else { None };
        let schedule = Arc::<Exchange<Schedule<Params>>>::default();
        let runner = FollowLoop::new(
            stream,
            declaration.prepare,
            declaration.process,
            input,
            outputs,
            schedule.clone(),
            self.context.mxl.clone(),
        );
        self.connectors[followed.0].1 = Some(self.loops.len());
        self.loops.push(LoopParts { runner: Box::new(runner), counter, schedule });
        Ok(())
    }

    /// Starts one thread for each loop. The loops call `events`, so it must not block.
    pub fn start(
        self,
        schedule: Schedule<Params>,
        events: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Running<Params>> {
        if let Some(input) = self.inputs.iter().flatten().next() {
            return error(format!("the input {} belongs to no loop", input.name));
        }
        if let Some(output) = self.outputs.iter().flatten().next() {
            return error(format!("the output {} belongs to no loop", output.name));
        }
        if let Some((name, _)) = self.context.outputs.iter().find(|(name, _)| !self.output_names.contains(name)) {
            return error(format!("the function has no output {name}"));
        }
        let connectors = self
            .connectors
            .into_iter()
            .map(|(connector, position)| (connector, position.expect("each input belongs to a loop")))
            .collect();
        Running::start(self.context.mxl, connectors, self.loops, schedule, Arc::new(events))
    }
}
