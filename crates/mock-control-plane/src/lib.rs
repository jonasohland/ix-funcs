//! A control plane for tests. It sends the states that a test gives it and has no logic of its own.

use std::{io, net::SocketAddr};

use ix_control::v1::{
    Chunk, DesiredState, FetchRequest, FunctionMessage, Registration, TableUpdate, WatchRequest,
    control_server::{Control, ControlServer},
    function_message::Message,
};
use prost_reflect::{DescriptorPool, DynamicMessage};
use tokio::{
    net::TcpListener,
    sync::{Mutex, mpsc},
    task::JoinHandle,
};
use tokio_stream::wrappers::{ReceiverStream, TcpListenerStream};
use tonic::{Request, Response, Status, Streaming, transport::Server};

/// The largest size of a chunk in `control.proto`.
const MAX_CHUNK: usize = 1 << 20;

pub struct ControlPlane {
    address: SocketAddr,
    sessions: Mutex<mpsc::Receiver<Session>>,
    watches: Mutex<mpsc::Receiver<Watch>>,
    fetches: Mutex<mpsc::Receiver<Fetch>>,
    server: JoinHandle<()>,
}

/// The connection of one function. Dropping it ends the connection.
pub struct Session {
    pub registration: Registration,
    states: mpsc::Sender<Result<DesiredState, Status>>,
    messages: Streaming<FunctionMessage>,
}

/// The call for the table updates of one instance. Dropping it ends the call.
pub struct Watch {
    pub request: WatchRequest,
    updates: mpsc::Sender<Result<TableUpdate, Status>>,
}

/// The call for the data of an asset. Dropping it ends the call.
pub struct Fetch {
    pub request: FetchRequest,
    chunks: mpsc::Sender<Result<Chunk, Status>>,
}

struct Service {
    sessions: mpsc::Sender<Session>,
    watches: mpsc::Sender<Watch>,
    fetches: mpsc::Sender<Fetch>,
}

#[tonic::async_trait]
impl Control for Service {
    type AttachStream = ReceiverStream<Result<DesiredState, Status>>;
    type WatchStream = ReceiverStream<Result<TableUpdate, Status>>;
    type FetchStream = ReceiverStream<Result<Chunk, Status>>;

    async fn attach(
        &self,
        request: Request<Streaming<FunctionMessage>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        let mut messages = request.into_inner();
        let Some(FunctionMessage { message: Some(Message::Registration(registration)) }) = messages.message().await?
        else {
            return Err(Status::invalid_argument("the first message is not a registration"));
        };
        let (states, receiver) = mpsc::channel(16);
        let session = Session { registration, states, messages };
        self.sessions.send(session).await.map_err(|_| Status::unavailable("the control plane has stopped"))?;
        Ok(Response::new(ReceiverStream::new(receiver)))
    }

    async fn watch(&self, request: Request<WatchRequest>) -> Result<Response<Self::WatchStream>, Status> {
        let (updates, receiver) = mpsc::channel(16);
        let watch = Watch { request: request.into_inner(), updates };
        self.watches.send(watch).await.map_err(|_| Status::unavailable("the control plane has stopped"))?;
        Ok(Response::new(ReceiverStream::new(receiver)))
    }

    async fn fetch(&self, request: Request<FetchRequest>) -> Result<Response<Self::FetchStream>, Status> {
        let (chunks, receiver) = mpsc::channel(1);
        let fetch = Fetch { request: request.into_inner(), chunks };
        self.fetches.send(fetch).await.map_err(|_| Status::unavailable("the control plane has stopped"))?;
        Ok(Response::new(ReceiverStream::new(receiver)))
    }
}

impl ControlPlane {
    /// Listens on the address. Port 0 selects a free port.
    pub async fn start(address: SocketAddr) -> io::Result<Self> {
        let listener = TcpListener::bind(address).await?;
        let address = listener.local_addr()?;
        let (session_sender, sessions) = mpsc::channel(16);
        let (watch_sender, watches) = mpsc::channel(16);
        let (fetch_sender, fetches) = mpsc::channel(16);
        let service = Service { sessions: session_sender, watches: watch_sender, fetches: fetch_sender };
        let server = Server::builder().add_service(ControlServer::new(service));
        let server = tokio::spawn(async move {
            if let Err(error) = server.serve_with_incoming(TcpListenerStream::new(listener)).await {
                tracing::error!("the server has failed: {error}");
            }
        });
        Ok(Self {
            address,
            sessions: Mutex::new(sessions),
            watches: Mutex::new(watches),
            fetches: Mutex::new(fetches),
            server,
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Waits for the next function.
    pub async fn accept(&self) -> Session {
        self.sessions.lock().await.recv().await.expect("the server runs as long as this object exists")
    }

    /// Waits for the next call for table updates.
    pub async fn accept_watch(&self) -> Watch {
        self.watches.lock().await.recv().await.expect("the server runs as long as this object exists")
    }

    /// Waits for the next call for the data of an asset.
    pub async fn accept_fetch(&self) -> Fetch {
        self.fetches.lock().await.recv().await.expect("the server runs as long as this object exists")
    }
}

impl Drop for ControlPlane {
    fn drop(&mut self) {
        self.server.abort();
    }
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

/// Reads a state from the JSON format of protobuf. The config and the parameters have their type
/// in the field `@type`, for example `type.googleapis.com/ix.video_invert.v1.Config`.
pub fn state_from_json(json: &str) -> Result<DesiredState, Box<dyn std::error::Error + Send + Sync>> {
    let pool = DescriptorPool::decode(include_bytes!(concat!(env!("OUT_DIR"), "/descriptors.bin")).as_slice())?;
    let descriptor = pool.get_message_by_name("ix.control.v1.DesiredState").expect("the definitions have the state");
    let mut deserializer = serde_json::Deserializer::from_str(json);
    let message = DynamicMessage::deserialize(descriptor, &mut deserializer)?;
    deserializer.end()?;
    Ok(message.transcode_to()?)
}
