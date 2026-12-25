//! The connection to the control plane.

mod connection;
mod fetch;
mod watch;

use std::time::Duration;

use ix_control::v1::{
    DesiredState, Failure, FetchRequest, FunctionMessage, WatchRequest, control_client::ControlClient,
    function_message::Message,
};
use ix_core::AssetLoader;
use tokio::{
    sync::mpsc::{self, error::TrySendError},
    task::JoinHandle,
    time::timeout,
};
use tonic::transport::{Channel, Endpoint};

use self::{connection::Incoming, watch::Watch};
pub use self::{connection::endpoint, fetch::Transfer, watch::next_updates};
use crate::manager::TableUser;

/// The time to send the last message before the process ends.
const LAST_MESSAGE_TIMEOUT: Duration = Duration::from_secs(1);

/// Dropping it ends the connection.
pub struct ControlPlane {
    endpoint: Endpoint,
    identity: String,
    task: JoinHandle<()>,
    pub incoming: mpsc::Receiver<Incoming>,
    connection: Option<Connection>,
    /// The number of the instance, and its table updates.
    pub watch: Option<(u64, Watch)>,
}

struct Connection {
    outgoing: mpsc::Sender<FunctionMessage>,
    client: ControlClient<Channel>,
}

pub struct Received {
    pub is_new_connection: bool,
    pub state: Option<DesiredState>,
}

impl Drop for ControlPlane {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl ControlPlane {
    pub fn connect(endpoint: Endpoint, identity: String, function: &'static str, version: &'static str) -> Self {
        let (sender, incoming) = mpsc::channel(16);
        let task = tokio::spawn(connection::run(endpoint.clone(), identity.clone(), function, version, sender));
        Self { endpoint, identity, task, incoming, connection: None, watch: None }
    }

    pub fn receive(&mut self, first: Incoming) -> Received {
        let mut received = Received { is_new_connection: false, state: None };
        let mut next = Some(first);
        while let Some(message) = next {
            match message {
                Incoming::Attached(outgoing, client) => {
                    self.connection = Some(Connection { outgoing, client });
                    self.watch = None;
                    // A state from the connection before this one is outdated.
                    received = Received { is_new_connection: true, state: None };
                }
                Incoming::State(state) => received.state = Some(state),
                Incoming::Detached => self.connection = None,
            }
            next = self.incoming.try_recv().ok();
        }
        received
    }

    /// Without a connection, messages are not needed. The next one starts with a new report.
    pub fn send(&self, messages: Vec<Message>) {
        let Some(connection) = &self.connection else { return };
        for message in messages {
            if let Err(TrySendError::Full(_)) = connection.outgoing.try_send(message.into()) {
                tracing::warn!("a message to the control plane is lost, because the queue is full");
            }
        }
    }

    /// Gets the table updates of this instance. A new instance needs a new call, because it can have
    /// other tables.
    pub fn watch_tables(&mut self, user: Option<TableUser>) {
        let (Some(connection), Some(user)) = (&self.connection, user) else {
            self.watch = None;
            return;
        };
        match &self.watch {
            Some((number, watch)) if *number == user.number => watch.set_revision(user.revision),
            _ => {
                let request =
                    WatchRequest { identity: self.identity.clone(), instance: user.name, revision: user.revision };
                self.watch = Some((user.number, Watch::start(connection.client.clone(), request)));
            }
        }
    }

    pub fn fetch(&self, sha256: [u8; 32], loader: AssetLoader) -> Transfer {
        let request = FetchRequest { identity: self.identity.clone(), sha256: sha256.into() };
        Transfer::start(self.endpoint.clone(), request, loader)
    }

    pub async fn report_failure(&mut self, error: String, revision: u64) {
        let Some(Connection { outgoing, client: _client }) = self.connection.take() else { return };
        let report = self.send_last(Message::Failure(Failure { error, revision }), outgoing);
        if timeout(LAST_MESSAGE_TIMEOUT, report).await.is_err() {
            tracing::warn!("the control plane has not ended the connection after the last message");
        }
    }

    /// Returns when the control plane has ended the connection, because it has then read the message.
    async fn send_last(&mut self, message: Message, outgoing: mpsc::Sender<FunctionMessage>) {
        if outgoing.send(message.into()).await.is_err() {
            return;
        }
        // This ends the stream to the control plane.
        drop(outgoing);
        while !matches!(self.incoming.recv().await, None | Some(Incoming::Detached)) {}
    }
}
