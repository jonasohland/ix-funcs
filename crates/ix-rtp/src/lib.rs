//! Converts entries of packet flows to RTP packets and back. It has no sockets and no threads.

mod clock;
mod entries;
mod header;
pub mod jpeg_xs;
mod presentation;
mod receiver;
mod reorder;
mod sender;

pub use clock::{Clock, FrameRate};
pub use entries::Entries;
pub use header::{HEADER_SIZE, Header};
pub use presentation::TimeSource;
pub use receiver::{Depacketizer, MAX_PATHS, Now, PathStats, Receiver, ReceiverConfig, ReceiverStats};
pub use sender::{Head, Packetizer, Sender};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The content of a packet or an entry is wrong.
    #[error("damaged data: {0}")]
    Damaged(String),
    #[error("not supported: {0}")]
    Unsupported(String),
    #[error("packet flow: {0}")]
    Flow(#[from] ix_packet_flow::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
