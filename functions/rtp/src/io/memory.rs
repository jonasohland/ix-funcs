use std::{collections::VecDeque, sync::Arc};

use super::batch::MESSAGE_COUNT;

/// The kernel combines packets to a message of at most this size.
const MESSAGE_SIZE: usize = 1 << 16;
/// More memory is only allocated while packets wait for missing ones.
const MAX_WAITING: usize = 256;

/// The memory for the next messages.
pub struct MessageMemory {
    next: [Arc<[u8]>; MESSAGE_COUNT],
    /// Memory with packets that were in use, in the order in which it was filled.
    waiting: VecDeque<Arc<[u8]>>,
}

impl MessageMemory {
    pub fn new() -> Self {
        Self { next: std::array::from_fn(|_| allocate()), waiting: VecDeque::new() }
    }

    /// Returns the memory for each message. Replaces memory that still has packets.
    pub fn prepare(&mut self) -> impl Iterator<Item = &mut [u8]> {
        let Self { next, waiting } = self;
        next.iter_mut().map(|memory| {
            if Arc::get_mut(memory).is_none() {
                let is_free = waiting.front_mut().is_some_and(|first| Arc::get_mut(first).is_some());
                let new = if is_free { waiting.pop_front() } else { None };
                waiting.push_back(std::mem::replace(memory, new.unwrap_or_else(allocate)));
                if waiting.len() > MAX_WAITING {
                    waiting.pop_front();
                }
            }
            Arc::get_mut(memory).expect("replaced memory has no packets")
        })
    }

    pub fn get(&self, index: usize) -> &Arc<[u8]> {
        &self.next[index]
    }
}

fn allocate() -> Arc<[u8]> {
    vec![0; MESSAGE_SIZE].into()
}
