use super::{DeclaredInput, InputId, Loop, Setup, error};
use crate::{
    Assets, Error, Result, Tables, Tick, audio::check_block_size, follow::FollowLoop, input::Select,
    processor::Processor,
};

impl<Params: Clone + Send + 'static> Setup<Params> {
    /// Declares a loop that runs for each grain of the video input `followed`, or for each frame of a packet input.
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
}
