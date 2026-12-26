use crate::{
    Assets, Result, Tables, Tick,
    audio::AudioBuffer,
    gpu::Stream,
    video::{Frame, Location},
};

/// Calculates the outputs of one tick. A processor in C++ is called through `native::Native`.
pub trait Processor<Params, Values>: Send {
    /// The declared inputs, outputs, tables and assets, which `Setup` compares with those of the loop.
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
    pub assets: &'a Assets,
    /// In the order of the declaration of the loop.
    pub inputs: &'a [Media],
    /// They have undefined content, so the processor must write all of it.
    pub outputs: &'a mut [Media],
    /// Is empty if the loop has no input or output on the GPU.
    pub stream: Option<&'a mut Stream>,
}

/// The media of an input or output in one tick.
#[derive(Debug)]
pub enum Media {
    Video(Frame),
    Audio(AudioBuffer),
}

impl Media {
    pub fn kind(&self) -> MediaKind {
        match self {
            Self::Video(_) => MediaKind::Video,
            Self::Audio(_) => MediaKind::Audio,
        }
    }

    /// Panics if the slot was not declared with `Setup::video_input` or `Setup::video_output`.
    pub fn video(&self) -> &Frame {
        match self {
            Self::Video(frame) => frame,
            Self::Audio(_) => panic!("the slot has audio"),
        }
    }

    /// Panics if the slot was not declared with `Setup::audio_input` or `Setup::audio_output`.
    pub fn audio(&self) -> &AudioBuffer {
        match self {
            Self::Audio(block) => block,
            Self::Video(_) => panic!("the slot has video"),
        }
    }

    /// Panics in the same cases as `audio`.
    pub fn audio_mut(&mut self) -> &mut AudioBuffer {
        match self {
            Self::Audio(block) => block,
            Self::Video(_) => panic!("the slot has video"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    Audio,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slots {
    pub inputs: Vec<Slot>,
    pub outputs: Vec<Slot>,
    pub tables: Vec<TableSlot>,
    /// Only the slots that a processor in C++ can use.
    pub assets: Vec<AssetSlot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub name: String,
    pub media: MediaKind,
    /// Audio is always on the host.
    pub location: Location,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableSlot {
    pub name: String,
    /// The size of the C struct in bytes.
    pub row_size: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetSlot {
    pub name: String,
    pub location: Location,
    /// The size of the C struct with the description in bytes, or 0.
    pub info_size: usize,
    /// The size of the C struct of the asset in bytes, or 0 if the asset is raw data.
    pub object_size: usize,
}
