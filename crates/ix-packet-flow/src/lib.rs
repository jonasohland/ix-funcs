//! Flows of coded frames or NAL units in shared memory, between processes on one host.
//!
//! A flow is a directory in an MXL domain. It has one writer and any number of readers. MXL ignores it.

mod directory;
mod entry;
mod futex;
mod layout;
mod mapping;
mod reader;
mod shared_bytes;
mod writer;

use std::{io, path::Path};

pub use directory::remove_unused;
pub use entry::{Entry, EntryInfo};
pub use futex::Notification;
pub use layout::Config;
pub use reader::{Read, Reader};
pub use shared_bytes::SharedBytes;
pub use writer::Writer;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the flow ID {0} is not a UUID")]
    InvalidId(String),
    #[error("a flow cannot have {} slots of {} bytes", .0.slot_count, .0.slot_size)]
    InvalidConfig(Config),
    /// The flow has a writer. For a short time, this can also be the case while another process removes the flow.
    #[error("the flow {0} is in use by another writer")]
    InUse(String),
    #[error("the flow {0} does not exist")]
    NotFound(String),
    /// Another version of this library has created the flow, or it is damaged.
    #[error("the layout of the flow {0} is not known")]
    UnknownLayout(String),
    /// An entry that would use more than half of the slots, or that is larger than the buffer of the reader.
    #[error("an entry of {size} bytes is larger than the maximum of {max} bytes")]
    TooLarge { size: usize, max: usize },
    #[error("the entry {0} is damaged")]
    Damaged(u64),
    #[error("{0}: {1}")]
    Io(String, io::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

fn io_error(path: &Path) -> impl Fn(io::Error) -> Error {
    move |error| Error::Io(path.display().to_string(), error)
}
