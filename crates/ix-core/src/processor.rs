use crate::{
    Result, Tables, Tick,
    gpu::Stream,
    video::{Frame, Location},
};

/// Calculates the outputs of one tick. A processor in C++ is called through `gpu::Native`.
pub trait Processor<Params, Values>: Send {
    /// The declared inputs, outputs and tables, which `Setup` compares with those of the loop.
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
    pub tables: &'a Tables,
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
    pub tables: Vec<TableSlot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub name: String,
    pub location: Location,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableSlot {
    pub name: String,
    /// The size of the C struct in bytes.
    pub row_size: usize,
}
