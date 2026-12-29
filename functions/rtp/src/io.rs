//! Sends and receives packets in batches. Another implementation can use AF_XDP or DPDK.

mod batch;
mod socket;

use std::{io, time::Duration};

use ix_rtp::MAX_PATHS;

pub use self::socket::SocketIo;
use crate::settings::Endpoint;

/// The maximum number of packets in one call.
pub const BATCH_SIZE: usize = 64;

/// The largest packet is one of 9000 bytes with its IP header.
const BUFFER_SIZE: usize = 9216;

pub type StreamId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PathId(u64);

impl PathId {
    const PATHS_PER_STREAM: u64 = MAX_PATHS as u64;

    pub fn new(stream: StreamId, index: usize) -> Self {
        Self(stream * Self::PATHS_PER_STREAM + index as u64)
    }

    pub fn stream(self) -> StreamId {
        self.0 / Self::PATHS_PER_STREAM
    }

    pub fn index(self) -> usize {
        (self.0 % Self::PATHS_PER_STREAM) as usize
    }
}

/// The memory for a received packet.
pub struct Buffer {
    memory: Box<[u8]>,
    size: usize,
}

impl Buffer {
    fn new() -> Self {
        Self { memory: vec![0; BUFFER_SIZE].into(), size: 0 }
    }
}

impl AsRef<[u8]> for Buffer {
    fn as_ref(&self) -> &[u8] {
        &self.memory[..self.size]
    }
}

/// The content of a UDP packet, in two parts.
#[derive(Clone, Copy)]
pub struct Packet<'a> {
    pub head: &'a [u8],
    pub data: &'a [u8],
}

pub trait PacketIo {
    fn open(&mut self, id: PathId, endpoint: &Endpoint) -> io::Result<()>;

    /// Does nothing if the path is not open.
    fn close(&mut self, id: PathId);

    /// Returns after the timeout, or earlier if there are packets, or if another thread has requested it.
    fn wait(&mut self, timeout: Option<Duration>) -> io::Result<()>;

    /// Adds one batch of packets to `received`. The buffers are taken from `free` if it has enough. Returns false if
    /// there are no more packets.
    fn receive(&mut self, free: &mut Vec<Buffer>, received: &mut Vec<(PathId, Buffer)>) -> bool;

    /// Returns the number of packets that were sent. It can be less than the number of `packets`, and the others can
    /// be sent later. There are at most `BATCH_SIZE`.
    fn send(&mut self, id: PathId, packets: &[Packet]) -> io::Result<usize>;
}
