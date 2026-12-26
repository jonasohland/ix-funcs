//! A control plane for tests. It sends the states that a test gives it and has no logic of its own.

mod calls;
mod json;

use std::{io, net::SocketAddr};

use ix_control::v1::{
    Chunk, DesiredState, FetchRequest, FunctionMessage, TableUpdate, WatchRequest,
    control_server::{Control, ControlServer},
    function_message::Message,
};
use tokio::{
    net::TcpListener,
    sync::{
        Mutex,
        mpsc::{self, error::SendError},
    },
    task::JoinHandle,
};
use tokio_stream::wrappers::{ReceiverStream, TcpListenerStream};
use tonic::{Request, Response, Status, Streaming, transport::Server};

pub use calls::{Fetch, Session, Watch};
pub use json::{Step, state_from_json, steps_from_json};

pub struct ControlPlane {
    address: SocketAddr,
    sessions: Mutex<mpsc::Receiver<Session>>,
    watches: Mutex<mpsc::Receiver<Watch>>,
    fetches: Mutex<mpsc::Receiver<Fetch>>,
    server: JoinHandle<()>,
}

struct Service {
    sessions: mpsc::Sender<Session>,
    watches: mpsc::Sender<Watch>,
    fetches: mpsc::Sender<Fetch>,
}

fn stopped<T>(_: SendError<T>) -> Status {
    Status::unavailable("the control plane has stopped")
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
        self.sessions.send(session).await.map_err(stopped)?;
        Ok(Response::new(ReceiverStream::new(receiver)))
    }

    async fn watch(&self, request: Request<WatchRequest>) -> Result<Response<Self::WatchStream>, Status> {
        let (updates, receiver) = mpsc::channel(16);
        let watch = Watch { request: request.into_inner(), updates };
        self.watches.send(watch).await.map_err(stopped)?;
        Ok(Response::new(ReceiverStream::new(receiver)))
    }

    async fn fetch(&self, request: Request<FetchRequest>) -> Result<Response<Self::FetchStream>, Status> {
        let (chunks, receiver) = mpsc::channel(1);
        let fetch = Fetch { request: request.into_inner(), chunks };
        self.fetches.send(fetch).await.map_err(stopped)?;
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
        next(&self.sessions).await
    }

    /// Waits for the next call for table updates.
    pub async fn accept_watch(&self) -> Watch {
        next(&self.watches).await
    }

    /// Waits for the next call for the data of an asset.
    pub async fn accept_fetch(&self) -> Fetch {
        next(&self.fetches).await
    }
}

async fn next<T>(calls: &Mutex<mpsc::Receiver<T>>) -> T {
    calls.lock().await.recv().await.expect("the server runs as long as this object exists")
}

impl Drop for ControlPlane {
    fn drop(&mut self) {
        self.server.abort();
    }
}
