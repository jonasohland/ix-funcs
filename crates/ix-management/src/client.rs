//! The connection to the control plane.

use std::{
    process,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ix_control::v1::{
    DesiredState, FetchRequest, FunctionMessage, Registration, TableUpdate, WatchRequest,
    control_client::ControlClient, function_message::Message,
};
use ix_core::{AssetError, AssetLoader, LoadedAsset};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};
use tokio_stream::wrappers::ReceiverStream;
use tonic::{
    Status,
    transport::{Channel, Endpoint},
};

use crate::{Error, Settings, unblock};

/// The delays between two attempts of a call.
pub const FIRST_DELAY: Duration = Duration::from_millis(100);
pub const MAX_DELAY: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(5);
/// Finds a connection that is lost without a message from the network.
const KEEP_ALIVE: Duration = Duration::from_secs(10);
/// The longest time between two chunks of an asset.
const CHUNK_TIMEOUT: Duration = Duration::from_secs(10);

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
    let mut client = ControlClient::new(endpoint.connect().await?);
    let (sender, receiver) = mpsc::channel(256);
    sender.try_send(FunctionMessage { message: Some(Message::Registration(registration.clone())) })?;
    let mut states = client.attach(ReceiverStream::new(receiver)).await?.into_inner();
    *attached = true;
    tracing::info!("connected to the control plane");
    incoming.send(Incoming::Attached(sender, client)).await?;
    while let Some(state) = states.message().await? {
        incoming.send(Incoming::State(state)).await?;
    }
    Ok(())
}

/// Gets the table updates of one instance. Dropping it ends the call.
pub struct Watch {
    /// Each update is complete, also if it was sent in several messages.
    pub updates: mpsc::Receiver<TableUpdate>,
    revision: Arc<AtomicU64>,
    task: JoinHandle<()>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Watch {
    pub fn start(client: ControlClient<Channel>, request: WatchRequest) -> Self {
        let (sender, updates) = mpsc::channel(16);
        let revision = Arc::new(AtomicU64::new(request.revision));
        let task = tokio::spawn(watch(client, request, revision.clone(), sender));
        Self { updates, revision, task }
    }

    /// Changes the revision for the next call.
    pub fn set_revision(&self, revision: u64) {
        self.revision.store(revision, Ordering::Relaxed);
    }
}

/// Calls again each time the stream ends.
async fn watch(
    mut client: ControlClient<Channel>,
    mut request: WatchRequest,
    revision: Arc<AtomicU64>,
    updates: mpsc::Sender<TableUpdate>,
) {
    let mut delay = FIRST_DELAY;
    loop {
        let mut received = false;
        request.revision = revision.load(Ordering::Relaxed);
        let result = read_updates(&mut client, &request, &updates, &mut received).await;
        if received {
            delay = FIRST_DELAY;
        }
        match result {
            Ok(()) => tracing::debug!("the control plane has ended the table updates"),
            Err(error) if delay == FIRST_DELAY => tracing::warn!("cannot get the table updates: {error}"),
            Err(error) => tracing::debug!("cannot get the table updates: {error}"),
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(MAX_DELAY);
    }
}

async fn read_updates(
    client: &mut ControlClient<Channel>,
    request: &WatchRequest,
    updates: &mpsc::Sender<TableUpdate>,
    received: &mut bool,
) -> Result<(), Status> {
    let mut stream = client.watch(request.clone()).await?.into_inner();
    while let Some(mut update) = stream.message().await? {
        while update.more {
            let Some(next) = stream.message().await? else {
                return Err(Status::data_loss("the stream has ended in an update"));
            };
            if (next.version, next.time, next.snapshot) != (update.version, update.time, update.snapshot) {
                return Err(Status::data_loss(format!("the update {} is not complete", update.version)));
            }
            update.more = next.more;
            update.rows.extend(next.rows);
        }
        if !*received && !update.snapshot {
            return Err(Status::data_loss("the first update is not a snapshot"));
        }
        *received = true;
        if updates.send(update).await.is_err() {
            break;
        }
    }
    Ok(())
}

/// Gets the data of an asset on a separate connection and loads it. Is empty if `cancelled` completes
/// before the end of the transfer.
pub async fn fetch(
    endpoint: Endpoint,
    request: FetchRequest,
    mut loader: AssetLoader,
    mut cancelled: oneshot::Receiver<()>,
) -> Option<Result<LoadedAsset, AssetError>> {
    let failed = |error: String| Some(Err(AssetError::Failed(error)));
    let too_slow = || failed(format!("the control plane has sent no data for {} s", CHUNK_TIMEOUT.as_secs()));
    let call = async {
        let channel = endpoint.connect().await.map_err(|error| Status::unavailable(error.to_string()))?;
        ControlClient::new(channel).fetch(request).await
    };
    let result = tokio::select! {
        _ = &mut cancelled => return None,
        result = timeout(CHUNK_TIMEOUT, call) => result,
    };
    let mut chunks = match result {
        Ok(Ok(response)) => response.into_inner(),
        Ok(Err(status)) => return failed(status.to_string()),
        Err(_) => return too_slow(),
    };
    loop {
        let result = tokio::select! {
            _ = &mut cancelled => return None,
            result = timeout(CHUNK_TIMEOUT, chunks.message()) => result,
        };
        let chunk = match result {
            Ok(Ok(Some(chunk))) => chunk,
            Ok(Ok(None)) => break,
            Ok(Err(status)) => return failed(status.to_string()),
            Err(_) => return too_slow(),
        };
        let result;
        (loader, result) = unblock(move || {
            let result = loader.write(&chunk.data);
            (loader, result)
        })
        .await;
        if let Err(error) = result {
            return Some(Err(error));
        }
    }
    Some(unblock(move || loader.finish()).await)
}
