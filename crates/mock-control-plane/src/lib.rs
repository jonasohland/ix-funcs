//! A control plane for tests. It sends the states that a test gives it and has no logic of its own.

use std::{io, net::SocketAddr};

use ix_control::v1::{
    DesiredState, FunctionMessage, Registration,
    control_server::{Control, ControlServer},
    function_message::Message,
};
use prost_reflect::{DescriptorPool, DynamicMessage};
use tokio::{net::TcpListener, sync::mpsc, task::JoinHandle};
use tokio_stream::wrappers::{ReceiverStream, TcpListenerStream};
use tonic::{Request, Response, Status, Streaming, transport::Server};

pub struct ControlPlane {
    address: SocketAddr,
    sessions: mpsc::Receiver<Session>,
    server: JoinHandle<()>,
}

/// The connection of one function. Dropping it ends the connection.
pub struct Session {
    pub registration: Registration,
    states: mpsc::Sender<Result<DesiredState, Status>>,
    messages: Streaming<FunctionMessage>,
}

struct Service(mpsc::Sender<Session>);

#[tonic::async_trait]
impl Control for Service {
    type AttachStream = ReceiverStream<Result<DesiredState, Status>>;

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
        self.0.send(session).await.map_err(|_| Status::unavailable("the control plane has stopped"))?;
        Ok(Response::new(ReceiverStream::new(receiver)))
    }
}

impl ControlPlane {
    /// Listens on the address. Port 0 selects a free port.
    pub async fn start(address: SocketAddr) -> io::Result<Self> {
        let listener = TcpListener::bind(address).await?;
        let address = listener.local_addr()?;
        let (sender, sessions) = mpsc::channel(16);
        let server = Server::builder().add_service(ControlServer::new(Service(sender)));
        let server = tokio::spawn(async move {
            if let Err(error) = server.serve_with_incoming(TcpListenerStream::new(listener)).await {
                tracing::error!("the server has failed: {error}");
            }
        });
        Ok(Self { address, sessions, server })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Waits for the next function.
    pub async fn accept(&mut self) -> Session {
        self.sessions.recv().await.expect("the server runs as long as this object exists")
    }
}

impl Drop for ControlPlane {
    fn drop(&mut self) {
        self.server.abort();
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
