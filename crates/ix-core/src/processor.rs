use crate::{
    Result, Tick,
    gpu::Stream,
    video::{Frame, Location},
};

/// Calculates the outputs of one tick. A processor in C++ is called through `gpu::Native`.
pub trait Processor<Params, Values>: Send {
    /// The declared inputs and outputs, which `Setup` compares with those of the loop.
    fn slots(&self) -> Option<Slots> {
        None
    }

    /// Does not block. Work on the GPU is added to the stream.
    fn process(&mut self, info: Info<Params, Values>) -> Result<()>;
}

pub struct Info<'a, Params, Values> {
    pub tick: Tick,
    pub params: &'a Params,
    pub values: &'a Values,
    /// In the order of the declaration of the loop.
    pub inputs: &'a [Frame],
    pub outputs: &'a [Frame],
    /// Is empty if the loop has no input or output on the GPU.
    pub stream: Option<&'a mut Stream>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slots {
    pub inputs: Vec<Slot>,
    pub outputs: Vec<Slot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub name: String,
    pub location: Location,
}
