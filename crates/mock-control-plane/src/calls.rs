use ix_control::v1::{
    Chunk, DesiredState, FetchRequest, FunctionMessage, Registration, TableUpdate, WatchRequest,
    function_message::Message,
};
use tokio::sync::mpsc;
use tonic::{Status, Streaming};

/// The largest size of a chunk in `control.proto`.
const MAX_CHUNK: usize = 1 << 20;

/// The connection of one function. Dropping it ends the connection.
pub struct Session {
    pub registration: Registration,
    pub(crate) states: mpsc::Sender<Result<DesiredState, Status>>,
    pub(crate) messages: Streaming<FunctionMessage>,
}

impl Session {
    pub async fn send(&self, state: DesiredState) -> Result<(), Status> {
        self.states.send(Ok(state)).await.map_err(|_| Status::unavailable("the function has disconnected"))
    }

    /// Waits for the next message. Is empty if the function has disconnected.
    pub async fn receive(&mut self) -> Option<Message> {
        match self.messages.message().await {
            Ok(message) => message?.message,
            Err(status) => {
                tracing::debug!("the stream has ended: {status}");
                None
            }
        }
    }
}

/// The call for the table updates of one instance. Dropping it ends the call.
pub struct Watch {
    pub request: WatchRequest,
    pub(crate) updates: mpsc::Sender<Result<TableUpdate, Status>>,
}

impl Watch {
    pub async fn send(&self, update: TableUpdate) -> Result<(), Status> {
        self.updates.send(Ok(update)).await.map_err(|_| Status::unavailable("the function has ended the call"))
    }

    /// Waits until the function has ended the call.
    pub async fn closed(&self) {
        self.updates.closed().await;
    }
}

/// The call for the data of an asset. Dropping it ends the call.
pub struct Fetch {
    pub request: FetchRequest,
    pub(crate) chunks: mpsc::Sender<Result<Chunk, Status>>,
}

impl Fetch {
    /// Sends a part of the data.
    pub async fn send(&self, data: &[u8]) -> Result<(), Status> {
        self.reply(Ok(Chunk { data: data.into() })).await
    }

    /// Sends the complete data and ends the call.
    pub async fn send_all(self, data: &[u8]) -> Result<(), Status> {
        for chunk in data.chunks(MAX_CHUNK) {
            self.send(chunk).await?;
        }
        Ok(())
    }

    pub async fn fail(self, status: Status) -> Result<(), Status> {
        self.reply(Err(status)).await
    }

    async fn reply(&self, chunk: Result<Chunk, Status>) -> Result<(), Status> {
        self.chunks.send(chunk).await.map_err(|_| Status::unavailable("the function has ended the call"))
    }

    /// Waits until the function has ended the call.
    pub async fn closed(&self) {
        self.chunks.closed().await;
    }
}
