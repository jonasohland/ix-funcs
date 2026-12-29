//! Loops, inputs, outputs and MXL flows of media functions. See `docs/core.md`.

mod adaptive;
mod assets;
pub mod audio;
mod black;
mod deadline;
mod exchange;
mod flow;
mod follow;
mod function;
#[cfg_attr(not(feature = "gpu"), path = "no_gpu.rs")]
pub mod gpu;
mod input;
mod layout;
pub mod mxl;
#[cfg(feature = "native")]
pub mod native;
mod output;
pub mod packets;
pub mod processor;
mod queue;
mod runner;
mod running;
mod schedule;
pub mod setup;
pub mod sink;
pub mod source;
mod stats;
mod tables;
mod time;
mod timeline;
pub mod video;
pub mod wait;
mod work;

pub use assets::{Asset, AssetBuffer, AssetError, AssetId, AssetLoader, AssetSpec, Assets, LoadedAsset, Need, Raw};
pub use deadline::DEFAULT_DEADLINE_OFFSET;
pub use function::{MediaFunction, NativeParams};
pub use input::{FlowRequest, OldFlows, OpenFlow, Select};
pub use running::{Event, Running};
pub use schedule::Schedule;
pub use setup::{Context, Loop, Setup};
pub use stats::Stats;
pub use tables::{Table, TableId, TableResult, TableRow, TableUpdate, Tables};
pub use timeline::Inputs;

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
    /// A flow whose format an input or this library does not accept.
    #[error("{0}")]
    Format(String),
    /// A wrong declaration or a wrong use of an instance.
    #[error("{0}")]
    Setup(String),
    #[error("packet flow: {0}")]
    PacketFlow(#[from] ix_packet_flow::Error),
    #[cfg(feature = "native")]
    #[error(transparent)]
    Processor(#[from] ix_processor::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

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
