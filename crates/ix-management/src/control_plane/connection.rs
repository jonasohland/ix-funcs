use std::{
    process,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ix_control::v1::{
    DesiredState, FunctionMessage, Registration, control_client::ControlClient, function_message::Message,
};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{
    Streaming,
    transport::{Channel, Endpoint},
};

use crate::{Error, backoff::Backoff};

const TIMEOUT: Duration = Duration::from_secs(5);
/// Finds a connection that is lost without a message from the network.
const KEEP_ALIVE: Duration = Duration::from_secs(10);

type Result<T, E = Box<dyn std::error::Error + Send + Sync>> = std::result::Result<T, E>;

pub enum Incoming {
    /// A new connection. The sender is used for all messages after the registration.
    /// The client is for other calls on the same connection.
    Attached(mpsc::Sender<FunctionMessage>, ControlClient<Channel>),
    State(DesiredState),
    /// The connection has ended.
    Detached,
}

/// Checks the address of the control plane.
pub fn endpoint(address: &str) -> Result<Endpoint, Error> {
    let invalid = |reason: &str| Error::Settings(format!("the control plane address {address:?} is invalid: {reason}"));
    let endpoint = Endpoint::from_shared(address.to_owned()).map_err(|error| invalid(&error.to_string()))?;
    match endpoint.uri().scheme_str() {
        Some("http") => {}
        Some("https") => return Err(invalid("TLS is not implemented")),
        _ => return Err(invalid("it does not start with http://")),
    }
    Ok(endpoint.connect_timeout(TIMEOUT).http2_keep_alive_interval(KEEP_ALIVE).keep_alive_timeout(TIMEOUT))
}

/// Connects again each time the connection ends.
pub async fn run(
    endpoint: Endpoint,
    identity: String,
    function: &str,
    version: &str,
    incoming: mpsc::Sender<Incoming>,
) {
    let registration =
        Registration { identity, function: function.into(), version: version.into(), process_id: process_id() };
    let mut backoff = Backoff::new();
    loop {
        match attach(&endpoint, &registration).await {
            Ok((attached, states)) => {
                tracing::info!("connected to the control plane");
                match forward(attached, states, &incoming).await {
                    Ok(()) => tracing::info!("the control plane has closed the connection"),
                    Err(error) => tracing::warn!("the connection to the control plane is lost: {error}"),
                }
                backoff.reset();
                let _ = incoming.send(Incoming::Detached).await;
            }
            Err(error) if backoff.is_first() => tracing::warn!("cannot connect to the control plane: {error}"),
            Err(error) => tracing::debug!("cannot connect to the control plane: {error}"),
        }
        tokio::time::sleep(backoff.next_delay()).await;
    }
}

/// Containers can all have the process ID 1, so the ID also has the start time.
fn process_id() -> String {
    let started = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!("{:x}-{started:x}", process::id())
}

async fn attach(endpoint: &Endpoint, registration: &Registration) -> Result<(Incoming, Streaming<DesiredState>)> {
    let mut client = ControlClient::new(endpoint.connect().await?);
    let (sender, receiver) = mpsc::channel(256);
    sender.try_send(Message::Registration(registration.clone()).into())?;
    let states = client.attach(ReceiverStream::new(receiver)).await?.into_inner();
    Ok((Incoming::Attached(sender, client), states))
}

async fn forward(
    attached: Incoming,
    mut states: Streaming<DesiredState>,
    incoming: &mpsc::Sender<Incoming>,
) -> Result<()> {
    incoming.send(attached).await?;
    while let Some(state) = states.message().await? {
        incoming.send(Incoming::State(state)).await?;
    }
    Ok(())
}
