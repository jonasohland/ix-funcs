use std::{
    future::poll_fn,
    pin::Pin,
    task::{Context, Poll},
};

use tokio::{sync::oneshot, task::JoinHandle};

use super::fetch::{Fetch, Fetched};
use crate::task::result;

/// The number of assets that are loaded at the same time.
pub const MAX_TRANSFERS: usize = 4;

struct Transfer<Key> {
    key: Key,
    task: JoinHandle<Fetched>,
    /// Dropping it cancels the transfer.
    cancel: Option<oneshot::Sender<()>>,
}

pub struct Transfers<Key>(Vec<Transfer<Key>>);

impl<Key> Transfers<Key> {
    pub fn new() -> Self {
        Self(Vec::with_capacity(MAX_TRANSFERS))
    }

    pub fn has_room(&self) -> bool {
        self.0.len() < MAX_TRANSFERS
    }

    pub fn start(&mut self, key: Key, fetch: Fetch) {
        let (cancel, cancelled) = oneshot::channel();
        self.0.push(Transfer { key, task: tokio::spawn(fetch.run(cancelled)), cancel: Some(cancel) });
    }

    pub fn cancel_unless(&mut self, is_needed: impl Fn(&Key) -> bool) {
        for transfer in &mut self.0 {
            if !is_needed(&transfer.key) {
                transfer.cancel = None;
            }
        }
    }

    /// Waits until one of the transfers has ended, and removes it.
    pub async fn next_ended(&mut self) -> (Key, Fetched) {
        poll_fn(|context| self.poll_ended(context)).await
    }

    fn poll_ended(&mut self, context: &mut Context) -> Poll<(Key, Fetched)> {
        for index in 0..self.0.len() {
            if let Poll::Ready(ended) = Pin::new(&mut self.0[index].task).poll(context) {
                return Poll::Ready((self.0.remove(index).key, result(ended)));
            }
        }
        Poll::Pending
    }
}
