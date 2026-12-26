//! The connection to the control plane.

mod connection;
mod fetch;
mod table_watch;
mod transfers;

use std::{
    process,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ix_control::v1::{
    DesiredState, Failure, FetchRequest, FunctionMessage, Registration, control_client::ControlClient,
    function_message::Message,
};
use ix_core::AssetLoader;
use tokio::{
    sync::mpsc::{self, error::TrySendError},
    task::JoinHandle,
    time::timeout,
};
use tonic::transport::{Channel, Endpoint};

use self::{connection::Incoming, fetch::Fetch};
pub use self::{
    connection::endpoint,
    table_watch::{TableUser, TableWatch},
    transfers::{MAX_TRANSFERS, Transfers},
};

/// The time to send the last message before the process ends.
const LAST_MESSAGE_TIMEOUT: Duration = Duration::from_secs(1);

/// Dropping it ends the connection.
pub struct ControlPlane {
    endpoint: Endpoint,
    registration: Registration,
    task: JoinHandle<()>,
    incoming: mpsc::Receiver<Incoming>,
    connection: Option<Connection>,
    connection_count: u64,
}

struct Connection {
    number: u64,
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
        let registration =
            Registration { identity, function: function.into(), version: version.into(), process_id: process_id() };
        let (task, incoming) = start(&endpoint, &registration);
        Self { endpoint, registration, task, incoming, connection: None, connection_count: 0 }
    }

    /// Ends the connection and starts a new one, which begins with a complete report.
    fn reconnect(&mut self) {
        self.task.abort();
        self.connection = None;
        (self.task, self.incoming) = start(&self.endpoint, &self.registration);
    }

    fn connection(&self) -> Option<&Connection> {
        self.connection.as_ref()
    }

    fn identity(&self) -> &str {
        &self.registration.identity
    }

    pub async fn receive(&mut self) -> Option<Received> {
        let mut next = Some(self.incoming.recv().await?);
        let mut received = Received { is_new_connection: false, state: None };
        while let Some(message) = next {
            match message {
                Incoming::Attached(outgoing, client) => {
                    self.connection_count += 1;
                    self.connection = Some(Connection { number: self.connection_count, outgoing, client });
                    // A state from the connection before this one is outdated.
                    received = Received { is_new_connection: true, state: None };
                }
                Incoming::State(state) => received.state = Some(state),
                Incoming::Detached => self.connection = None,
            }
            next = self.incoming.try_recv().ok();
        }
        Some(received)
    }

    /// Without a connection, messages are not needed. The next one starts with a new report.
    pub fn send(&mut self, messages: Vec<Message>) {
        let Some(connection) = &self.connection else { return };
        for message in messages {
            if let Err(TrySendError::Full(_)) = connection.outgoing.try_send(message.into()) {
                // The control plane would have a wrong state if only this message was dropped.
                tracing::warn!("connecting again, because the control plane does not read the messages");
                self.reconnect();
                return;
            }
        }
    }

    pub fn fetch(&self, loader: AssetLoader) -> Fetch {
        let request = FetchRequest { identity: self.identity().into(), sha256: loader.sha256().into() };
        Fetch { endpoint: self.endpoint.clone(), request, loader }
    }

    pub async fn report_failure(&mut self, error: String, revision: u64) {
        let Some(Connection { outgoing, client: _client, .. }) = self.connection.take() else { return };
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

fn start(endpoint: &Endpoint, registration: &Registration) -> (JoinHandle<()>, mpsc::Receiver<Incoming>) {
    let (sender, incoming) = mpsc::channel(16);
    (tokio::spawn(connection::run(endpoint.clone(), registration.clone(), sender)), incoming)
}

/// Containers can all have the process ID 1, so the ID also has the start time.
fn process_id() -> String {
    let started = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!("{:x}-{started:x}", process::id())
}

#[cfg(test)]
mod tests {
    use ix_control::v1::TableStatus;

    use super::*;

    #[tokio::test]
    async fn connects_again_if_the_queue_is_full() {
        let server = mock_control_plane::ControlPlane::start(([127, 0, 0, 1], 0).into()).await.unwrap();
        let endpoint = endpoint(&format!("http://{}", server.address())).unwrap();
        let mut control_plane = ControlPlane::connect(endpoint, "test".into(), "function", "0");
        assert!(control_plane.receive().await.unwrap().is_new_connection);
        let first = server.accept().await;

        control_plane.send(vec![Message::Tables(TableStatus::default()); connection::MAX_MESSAGES + 1]);
        let second = timeout(Duration::from_secs(5), server.accept()).await.unwrap();
        assert_eq!(second.registration, first.registration);
        assert!(control_plane.receive().await.unwrap().is_new_connection);
    }
}
