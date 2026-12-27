use ix_proto::v1::native::ix_rational;

use super::{Loop, Setup, error};
use crate::{
    Assets, Error, Inputs, Result, Tables, Tick, black::BlackFrames, deadline::Deadline, input::AlignedInput,
    processor::Processor, time::Rate, timeline::TimelineLoop, video::Location,
};

impl<Params: Clone + Send + 'static> Setup<Params> {
    /// Declares a loop that runs for each index of `rate`, which is the rate of its outputs. All inputs have
    /// video. The loop reads the grains at the time of the index and waits for them until the deadline, see
    /// `Context::deadline_offset`. An input without a flow is not waited for.
    ///
    /// A missing grain is replaced with the last good one for up to `max_repeats` ticks, and then with
    /// black. The loop does not wait for an input with `Select::Latest`, and `max_repeats` does not apply
    /// to it.
    pub fn timeline<Values, Prepare, Process>(
        &mut self,
        rate: ix_rational,
        max_repeats: u32,
        declaration: Loop<Prepare, Process>,
    ) -> Result<()>
    where
        Values: Send + 'static,
        Prepare: FnMut(Tick, &Params, &Tables, &Assets, &mut Inputs) -> Values + Send + 'static,
        Process: Processor<Params, Values> + 'static,
    {
        self.add_timeline(rate, max_repeats, declaration, Deadline::fixed(self.deadline_offset.clone()))
    }

    /// Declares a loop like `timeline` that selects its own deadline. It measures how late the grains of each
    /// input are, and waits for the largest number of inputs with the lowest offset. `Context::deadline_offset`
    /// is the maximum. The loop does not wait for an input that is later than this or has stopped.
    ///
    /// Such an input has its newest grain before the time of the tick, and the state `Repeated`. It is black if
    /// this grain is more than `max_repeats` ticks old.
    pub fn adaptive<Values, Prepare, Process>(
        &mut self,
        rate: ix_rational,
        max_repeats: u32,
        declaration: Loop<Prepare, Process>,
    ) -> Result<()>
    where
        Values: Send + 'static,
        Prepare: FnMut(Tick, &Params, &Tables, &Assets, &mut Inputs) -> Values + Send + 'static,
        Process: Processor<Params, Values> + 'static,
    {
        let deadline = Deadline::adaptive(self.deadline_offset.clone(), declaration.inputs.len());
        self.add_timeline(rate, max_repeats, declaration, deadline)
    }

    fn add_timeline<Values, Prepare, Process>(
        &mut self,
        rate: ix_rational,
        max_repeats: u32,
        declaration: Loop<Prepare, Process>,
        deadline: Deadline,
    ) -> Result<()>
    where
        Values: Send + 'static,
        Prepare: FnMut(Tick, &Params, &Tables, &Assets, &mut Inputs) -> Values + Send + 'static,
        Process: Processor<Params, Values> + 'static,
    {
        if rate.numerator == 0 || rate.denominator == 0 {
            return error("the rate of the loop is not valid");
        }
        let Loop { inputs: ids, outputs, tables, assets, prepare, process } = declaration;
        let mut parts = self.take_parts(&ids, &outputs, (&tables, &assets), process, None)?;
        let rate = Rate::new(rate, self.context.mxl.clone());
        // Times are rounded, so the limit is between two ticks.
        let max_age = rate.tick(max_repeats.into()).time + rate.tick(1).time / 2;

        let mut black = BlackFrames::default();
        let mut inputs = Vec::with_capacity(ids.len());
        for ((input, _), connector) in parts.inputs.into_iter().zip(&parts.link.connectors) {
            let frame = connector.largest_frame()?;
            let (layout, color) = frame.ok_or_else(|| Error::Unsupported("the input has no video".into()))?;
            let gpu = match input.slot().location {
                Location::Host => None,
                Location::Gpu => Some((self.gpu()?, parts.work.stream.as_mut().expect("the loop has a stream"))),
            };
            inputs.push(AlignedInput::new(input, black.get(layout, color, gpu)?, max_age));
        }
        let runner = TimelineLoop::new(parts.work, prepare, inputs, Inputs::new(&ids), rate, deadline);
        self.push_loop(Box::new(runner), parts.link);
        Ok(())
    }
}
