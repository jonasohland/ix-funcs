//! Loops, inputs, outputs and MXL flows of media functions. See `docs/core.md`.

pub mod follow;
#[cfg(feature = "gpu")]
pub mod gpu;
pub mod layout;
pub mod mxl;
pub mod sink;
pub mod source;
pub mod wait;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("MXL: {0}")]
    Mxl(#[from] ::mxl::Error),
    #[error("{0}: {1}")]
    Io(String, std::io::Error),
    #[error("flow definition: {0}")]
    FlowDefinition(#[from] serde_json::Error),
    #[error("{0}")]
    Unsupported(String),
    #[cfg(feature = "gpu")]
    #[error(transparent)]
    Processor(#[from] ix_processor::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug)]
pub struct Tick {
    /// Exact, identifies the output grain.
    pub index: u64,
    /// TAI time of the index in nanoseconds.
    pub time: u64,
}

/// The memory of one grain. It is shared with other processes, so there is no reference to it.
#[derive(Clone, Copy, Debug)]
pub struct Grain {
    pub index: u64,
    /// Position in the ring buffer of the flow.
    pub slot: usize,
    pub data: *mut u8,
    pub size: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Availability {
    Ready,
    /// The grain is not there yet.
    Pending,
    /// The grain can no longer be read.
    Lost,
    /// The source has to be opened again.
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Validity {
    Valid,
    Invalid,
}
