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

use crate::Settings;

const FIRST_DELAY: Duration = Duration::from_millis(100);
const MAX_DELAY: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(5);
/// Finds a connection that is lost without a message from the network.
const KEEP_ALIVE: Duration = Duration::from_secs(10);

pub enum Incoming {
    /// A new connection. The sender is used for all messages after the registration.
    Attached(mpsc::Sender<FunctionMessage>),
    State(DesiredState),
}

/// Connects again each time the connection ends.
pub async fn run(settings: Settings, function: &str, version: &str, incoming: mpsc::Sender<Incoming>) {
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
        match attach(&settings.control_plane, &registration, &incoming, &mut attached).await {
            Ok(()) => tracing::info!("the control plane has closed the connection"),
            Err(error) if attached => tracing::warn!("the connection to the control plane is lost: {error}"),
            Err(error) if delay == FIRST_DELAY => tracing::warn!("cannot connect to the control plane: {error}"),
            Err(error) => tracing::debug!("cannot connect to the control plane: {error}"),
        }
        if attached {
            delay = FIRST_DELAY;
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(MAX_DELAY);
    }
}

async fn attach(
    address: &str,
    registration: &Registration,
    incoming: &mpsc::Sender<Incoming>,
    attached: &mut bool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let channel = Endpoint::from_shared(address.to_owned())?
        .connect_timeout(TIMEOUT)
        .http2_keep_alive_interval(KEEP_ALIVE)
        .keep_alive_timeout(TIMEOUT)
        .connect()
        .await?;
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
