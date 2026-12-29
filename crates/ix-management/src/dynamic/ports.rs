use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use ix_control::v1::{InputStatus, OutputStatus, function_message::Message, input_status, output_status};
use tokio::sync::mpsc;

use super::{Direction, Monitor, Port, PortError, PortFailure, Update, desired::DesiredPort};
use crate::{backoff::Backoff, status::Status};

/// The time between two attempts to open an input or output.
const RETRY: Duration = Duration::from_millis(100);
/// An input or output that was open for this time is opened again without a longer delay after a failure.
const STABLE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Opening,
    NotAccepted,
    Open,
}

struct Open<T> {
    number: u64,
    since: Instant,
    port: T,
}

struct Entry<T> {
    desired: DesiredPort,
    status: Status<State>,
    open: Option<Open<T>>,
    next_attempt: Instant,
    /// The delays after failures of an open input or output.
    backoff: Backoff,
}

impl<T> Entry<T> {
    fn new(desired: DesiredPort) -> Self {
        let status = Status::new(State::Opening);
        Self { desired, status, open: None, next_attempt: Instant::now(), backoff: Backoff::new() }
    }

    fn message(&self, direction: Direction) -> Message {
        let (name, flow_id, error) =
            (self.desired.name.clone(), self.desired.flow_id.clone(), self.status.error.clone());
        match direction {
            Direction::Input => {
                let state = match self.status.state {
                    State::Opening => input_status::State::Opening,
                    State::NotAccepted => input_status::State::NotAccepted,
                    State::Open => input_status::State::Connected,
                };
                Message::Input(InputStatus { input: name, flow_id, state: state.into(), error })
            }
            Direction::Output => {
                let state = match self.status.state {
                    State::Opening | State::NotAccepted => output_status::State::Opening,
                    State::Open => output_status::State::Active,
                };
                Message::Output(OutputStatus { output: name, flow_id, state: state.into(), error })
            }
        }
    }
}

/// All inputs or all outputs of an instance. The key is the name.
pub struct Ports<T> {
    direction: Direction,
    entries: BTreeMap<String, Entry<T>>,
}

impl<T> Ports<T> {
    pub fn new(direction: Direction) -> Self {
        Self { direction, entries: BTreeMap::new() }
    }

    /// Closes everything that was removed or changed. `open_next` opens the new and changed ones.
    pub fn set(&mut self, desired: Vec<DesiredPort>) -> Vec<Message> {
        let mut messages = Vec::new();
        let mut old = std::mem::take(&mut self.entries);
        for desired in desired {
            let unchanged = old.remove(&desired.name).filter(|entry| entry.desired == desired);
            let entry = unchanged.unwrap_or_else(|| {
                let entry = Entry::new(desired);
                messages.push(entry.message(self.direction));
                entry
            });
            self.entries.insert(entry.desired.name.clone(), entry);
        }
        messages
    }

    /// Passes new parameters to everything that is open.
    pub fn update(&mut self, mut update: impl FnMut(&mut T, Port) -> Update) -> Vec<Message> {
        let mut messages = Vec::new();
        for entry in self.entries.values_mut() {
            let DesiredPort { name, flow_id } = &entry.desired;
            let port = Port { name, flow_id };
            if entry.open.as_mut().is_some_and(|open| update(&mut open.port, port) == Update::Reopen) {
                *entry = Entry::new(entry.desired.clone());
                messages.push(entry.message(self.direction));
            }
        }
        messages
    }

    pub fn messages(&self) -> impl Iterator<Item = Message> {
        self.entries.values().map(|entry| entry.message(self.direction))
    }

    pub fn next_attempt(&self) -> Option<Instant> {
        self.entries.values().filter(|entry| entry.open.is_none()).map(|entry| entry.next_attempt).min()
    }

    /// Opens the one that has waited for the longest time, so that one that fails does not delay others.
    pub fn open_next(
        &mut self,
        number: u64,
        failures: &mpsc::UnboundedSender<PortFailure>,
        open: impl FnOnce(Port, Monitor) -> Result<T, PortError>,
    ) -> Option<Message> {
        let direction = self.direction;
        let closed = self.entries.values_mut().filter(|entry| entry.open.is_none());
        let entry = closed.min_by_key(|entry| entry.next_attempt)?;
        let DesiredPort { name, flow_id } = &entry.desired;
        let monitor = Monitor { direction, name: name.clone(), number, failures: failures.clone() };
        let error = match open(Port { name, flow_id }, monitor) {
            Ok(port) => {
                tracing::info!("the {direction} {name} is open with the flow {flow_id}");
                entry.open = Some(Open { number, since: Instant::now(), port });
                entry.status = Status::new(State::Open);
                return Some(entry.message(direction));
            }
            Err(error) => error,
        };
        entry.next_attempt = Instant::now() + RETRY;
        let state = match error {
            PortError::NotAccepted(_) => State::NotAccepted,
            _ => State::Opening,
        };
        if !entry.status.fail(state, &error) {
            return None;
        }
        tracing::info!("cannot open the {direction} {name} with the flow {flow_id}: {error}");
        Some(entry.message(direction))
    }

    /// Closes an open input or output after a failure. The failure can be older than its last change.
    pub fn handle_failure(&mut self, failure: &PortFailure) -> Option<Message> {
        let PortFailure { name, number, error, .. } = failure;
        let entry = self.entries.get_mut(name)?;
        let open = entry.open.take_if(|open| open.number == *number)?;
        tracing::warn!("the {} {name} has failed: {error}", self.direction);
        if open.since.elapsed() >= STABLE {
            entry.backoff.reset();
        }
        drop(open);
        entry.next_attempt = Instant::now() + entry.backoff.next_delay();
        entry.status.fail(State::Opening, error);
        Some(entry.message(self.direction))
    }
}
