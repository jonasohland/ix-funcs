//! The connection to the control plane.

use std::{
    process,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ix_control::v1::{
    DesiredState, FunctionMessage, Registration, control_client::ControlClient, function_message::Message,
};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::Endpoint;

use crate::{Error, Settings};

const FIRST_DELAY: Duration = Duration::from_millis(100);
const MAX_DELAY: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(5);
/// Finds a connection that is lost without a message from the network.
const KEEP_ALIVE: Duration = Duration::from_secs(10);

pub enum Incoming {
    /// A new connection. The sender is used for all messages after the registration.
    Attached(mpsc::Sender<FunctionMessage>),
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
    settings: Settings,
    function: &str,
    version: &str,
    incoming: mpsc::Sender<Incoming>,
) {
    let started = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let registration = Registration {
        identity: settings.identity,
        function: function.into(),
        version: version.into(),
        // Containers can all have the process ID 1, so the ID also has the start time.
        process_id: format!("{:x}-{started:x}", process::id()),
    };
    let mut delay = FIRST_DELAY;
    loop {
        let mut attached = false;
        match attach(&endpoint, &registration, &incoming, &mut attached).await {
            Ok(()) => tracing::info!("the control plane has closed the connection"),
            Err(error) if attached => tracing::warn!("the connection to the control plane is lost: {error}"),
            Err(error) if delay == FIRST_DELAY => tracing::warn!("cannot connect to the control plane: {error}"),
            Err(error) => tracing::debug!("cannot connect to the control plane: {error}"),
        }
        if attached {
            delay = FIRST_DELAY;
            let _ = incoming.send(Incoming::Detached).await;
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(MAX_DELAY);
    }
}

async fn attach(
    endpoint: &Endpoint,
    registration: &Registration,
    incoming: &mpsc::Sender<Incoming>,
    attached: &mut bool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let channel = endpoint.connect().await?;
    let (sender, receiver) = mpsc::channel(256);
    sender.try_send(FunctionMessage { message: Some(Message::Registration(registration.clone())) })?;
    let mut states = ControlClient::new(channel).attach(ReceiverStream::new(receiver)).await?.into_inner();
    *attached = true;
    tracing::info!("connected to the control plane");
    incoming.send(Incoming::Attached(sender)).await?;
    while let Some(state) = states.message().await? {
        incoming.send(Incoming::State(state)).await?;
    }
    Ok(())
}
