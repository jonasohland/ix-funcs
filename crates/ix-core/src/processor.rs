use crate::{
    Assets, Result, Tables, Tick, Validity,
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

    /// Does not block. Work on the GPU is added to the stream. `Native` lets the stream wait for the copies of
    /// the inputs, or the C++ processor does it itself.
    fn process(&mut self, info: Info<Params, Values>) -> Result<()>;

    /// Is called after the work of the last call of `process` has finished, and before its outputs are committed.
    /// Does not block.
    ///
    /// The outputs are not valid if the processor could not use an input, for example a damaged codestream. The
    /// loop then commits them as invalid and continues. After an error, the loop ends.
    fn finish(&mut self) -> Result<Validity> {
        Ok(Validity::Valid)
    }
}

pub struct Info<'a, Params, Values> {
    pub tick: Tick,
    pub params: &'a Params,
    pub values: &'a Values,
    pub tables: &'a Tables,
    pub assets: &'a Assets,
    /// In the order of the declaration of the loop.
    pub inputs: &'a [Media],
    /// One for each input.
    pub input_statuses: &'a [InputStatus],
    /// They have undefined content, so the processor must write all of it.
    pub outputs: &'a mut [Media],
    /// Is empty if the loop has no input or output on the GPU.
    pub stream: Option<&'a mut Stream>,
}

/// How an input got its media for one tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InputStatus {
    pub state: InputState,
    /// The time in nanoseconds between the grain and the tick. Is 0 without a grain.
    pub age: i64,
    /// From 0 to 1, the position of the tick between the grain and the next one. Is 0 with
    /// `Select::Latest`.
    pub phase: f32,
}

impl InputStatus {
    pub(crate) const LIVE: Self = Self::without_grain(InputState::Live);

    pub(crate) const fn without_grain(state: InputState) -> Self {
        Self { state, age: 0, phase: 0.0 }
    }
}

/// The frame is black in the last three states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputState {
    /// The media of the tick. With `Select::Latest`, this is the newest complete grain of the flow, also if an
    /// earlier tick has used it. The age then increases if the source stops.
    Live,
    /// The media of the tick is missing, so this is the newest one before it. With `Select::Latest`, a newer
    /// grain is invalid or lost, or the grain is from an earlier connection.
    Repeated,
    Replaced,
    /// The input is not needed in this tick.
    Skipped,
    Unconnected,
}

/// The media of an input or output in one tick.
#[derive(Debug)]
pub enum Media {
    Video(Frame),
    Audio(AudioBuffer),
    Data(DataBuffer),
}

impl Media {
    pub fn kind(&self) -> MediaKind {
        match self {
            Self::Video(_) => MediaKind::Video,
            Self::Audio(_) => MediaKind::Audio,
            Self::Data(_) => MediaKind::Data,
        }
    }

    /// Panics if the slot was not declared with `Setup::video_input` or `Setup::video_output`.
    pub fn video(&self) -> &Frame {
        match self {
            Self::Video(frame) => frame,
            _ => panic!("the slot has no video"),
        }
    }

    /// Panics if the slot was not declared with `Setup::audio_input` or `Setup::audio_output`.
    pub fn audio(&self) -> &AudioBuffer {
        match self {
            Self::Audio(block) => block,
            _ => panic!("the slot has no audio"),
        }
    }

    /// Panics in the same cases as `audio`.
    pub fn audio_mut(&mut self) -> &mut AudioBuffer {
        match self {
            Self::Audio(block) => block,
            _ => panic!("the slot has no audio"),
        }
    }

    /// Panics if the slot was not declared with `Setup::packet_input` or `Setup::packet_output`.
    pub fn data(&self) -> &DataBuffer {
        match self {
            Self::Data(buffer) => buffer,
            _ => panic!("the slot has no data"),
        }
    }

    /// Panics in the same cases as `data`.
    pub fn data_mut(&mut self) -> &mut DataBuffer {
        match self {
            Self::Data(buffer) => buffer,
            _ => panic!("the slot has no data"),
        }
    }
}

/// Host memory for the coded media of one tick.
#[derive(Debug)]
pub struct DataBuffer {
    pub data: *mut u8,
    /// The maximum size.
    pub capacity: usize,
    /// The number of bytes. For an output, the processor sets this in `process`, also if the GPU writes the data
    /// later. The loop fails if it is 0.
    pub size: usize,
}

impl DataBuffer {
    /// A placeholder until the first tick.
    pub(crate) const EMPTY: Self = Self { data: std::ptr::null_mut(), capacity: 0, size: 0 };
}

// The pointer belongs to the input or output, which is used by the same loop.
unsafe impl Send for DataBuffer {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    Audio,
    Data,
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
    /// Audio and data are always on the host.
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
