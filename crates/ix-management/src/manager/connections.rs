//! The desired connections of an instance.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use ix_control::v1::{Connection, InputStatus, function_message::Message, input_status::State};
use ix_core::Running;

/// The time between two attempts to open a flow.
const RETRY: Duration = Duration::from_millis(100);

/// A desired connection of an input.
struct Link {
    flow_id: String,
    state: State,
    error: String,
    /// The flow is open and belongs to the loop.
    open: bool,
    /// The time of the next attempt to open the flow.
    next_attempt: Instant,
}

impl Link {
    fn new(flow_id: String) -> Self {
        Self { flow_id, state: State::Opening, error: String::new(), open: false, next_attempt: Instant::now() }
    }

    fn message(&self, input: &str) -> Message {
        Message::Input(InputStatus {
            input: input.into(),
            flow_id: self.flow_id.clone(),
            state: self.state.into(),
            error: self.error.clone(),
        })
    }
}

/// The key is the input.
#[derive(Default)]
pub struct Connections(BTreeMap<String, Link>);

impl Connections {
    /// Changes the desired connections. An input keeps its flow until the new one is open.
    pub fn set<Params: Clone + Send + 'static>(
        &mut self,
        running: &Running<Params>,
        connections: Vec<Connection>,
    ) -> Vec<Message> {
        let mut messages = Vec::new();
        let mut old = std::mem::take(&mut self.0);
        for Connection { input, flow_id } in connections {
            let unchanged = old.remove(&input).filter(|link| link.flow_id == flow_id);
            let link = unchanged.unwrap_or_else(|| {
                let link = Link::new(flow_id);
                messages.push(link.message(&input));
                link
            });
            self.0.insert(input, link);
        }
        for input in old.keys() {
            if let Err(error) = running.disconnect(input) {
                tracing::error!("cannot disconnect the input {input}: {error}");
            }
        }
        messages
    }

    pub fn messages(&self) -> impl Iterator<Item = Message> {
        self.0.iter().map(|(input, link)| link.message(input))
    }

    pub fn next_attempt(&self) -> Option<Instant> {
        self.0.values().filter(|link| !link.open).map(|link| link.next_attempt).min()
    }

    pub fn start_attempt(&mut self) -> Option<(String, String)> {
        let now = Instant::now();
        let waiting = self.0.iter_mut().filter(|(_, link)| !link.open && link.next_attempt <= now);
        // The flow that has waited for the longest time, so that a missing one does not delay others.
        let (input, link) = waiting.min_by_key(|(_, link)| link.next_attempt)?;
        link.next_attempt = now + RETRY;
        Some((input.clone(), link.flow_id.clone()))
    }

    pub fn needs(&self, input: &str, flow_id: &str) -> bool {
        self.0.get(input).is_some_and(|link| !link.open && link.flow_id == flow_id)
    }

    pub fn handle_attempt(&mut self, input: &str, result: ix_core::Result<()>) -> Option<Message> {
        let link = self.0.get_mut(input)?;
        let Err(error) = result else {
            // The loop reports when it uses the flow.
            link.open = true;
            return None;
        };
        let state = match error {
            ix_core::Error::Format(_) => State::NotAccepted,
            _ => State::Opening,
        };
        let error = error.to_string();
        link.next_attempt = Instant::now() + RETRY;
        if (link.state, &link.error) == (state, &error) {
            return None;
        }
        tracing::info!("cannot open the flow {} for the input {input}: {error}", link.flow_id);
        link.state = state;
        link.error = error;
        Some(link.message(input))
    }

    pub fn handle_connected(&mut self, input: &str, flow_id: &str) -> Option<Message> {
        let link = self.open_link(input, flow_id)?;
        tracing::info!("the input {input} is connected to the flow {flow_id}");
        link.state = State::Connected;
        link.error.clear();
        Some(link.message(input))
    }

    pub fn handle_closed(&mut self, input: &str, flow_id: &str) -> Option<Message> {
        let link = self.open_link(input, flow_id)?;
        tracing::info!("the flow {flow_id} of the input {input} is closed");
        *link = Link::new(flow_id.into());
        Some(link.message(input))
    }

    /// An event can be older than the last change of the connection.
    fn open_link(&mut self, input: &str, flow_id: &str) -> Option<&mut Link> {
        self.0.get_mut(input).filter(|link| link.open && link.flow_id == flow_id)
    }
}
