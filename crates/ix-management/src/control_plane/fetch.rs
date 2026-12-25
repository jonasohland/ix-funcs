use std::time::Duration;

use ix_control::v1::{FetchRequest, control_client::ControlClient};
use ix_core::{AssetError, AssetLoader, LoadedAsset};
use tokio::{sync::oneshot, task::JoinHandle, time::timeout};
use tonic::{Status, transport::Endpoint};

use crate::task::unblock;

/// The longest time between two chunks of an asset.
const CHUNK_TIMEOUT: Duration = Duration::from_secs(10);

/// The transfer of an asset. Dropping it cancels the transfer.
pub struct Transfer {
    /// The result is empty if the transfer was cancelled.
    pub task: JoinHandle<Option<Result<LoadedAsset, AssetError>>>,
    cancel: Option<oneshot::Sender<()>>,
}

impl Transfer {
    pub fn start(endpoint: Endpoint, request: FetchRequest, loader: AssetLoader) -> Self {
        let (cancel, cancelled) = oneshot::channel();
        let task = tokio::spawn(async move {
            match fetch(endpoint, request, loader, cancelled).await {
                Ok(asset) => Some(Ok(asset)),
                Err(End::Error(error)) => Some(Err(error)),
                Err(End::Cancelled) => None,
            }
        });
        Self { task, cancel: Some(cancel) }
    }

    pub fn cancel(&mut self) {
        self.cancel = None;
    }
}

/// Why a transfer has ended without an asset.
enum End {
    Cancelled,
    Error(AssetError),
}

impl From<AssetError> for End {
    fn from(error: AssetError) -> Self {
        Self::Error(error)
    }
}

/// Gets the data of an asset on a separate connection and loads it.
async fn fetch(
    endpoint: Endpoint,
    request: FetchRequest,
    mut loader: AssetLoader,
    mut cancelled: oneshot::Receiver<()>,
) -> Result<LoadedAsset, End> {
    let call = async {
        let channel = endpoint.connect().await.map_err(|error| Status::unavailable(error.to_string()))?;
        ControlClient::new(channel).fetch(request).await
    };
    let mut chunks = receive(call, &mut cancelled).await?.into_inner();
    while let Some(chunk) = receive(chunks.message(), &mut cancelled).await? {
        loader = unblock(move || loader.write(&chunk.data).map(|()| loader)).await?;
    }
    Ok(unblock(move || loader.finish()).await?)
}

async fn receive<T>(
    call: impl Future<Output = Result<T, Status>>,
    cancelled: &mut oneshot::Receiver<()>,
) -> Result<T, End> {
    let result = tokio::select! {
        _ = cancelled => return Err(End::Cancelled),
        result = timeout(CHUNK_TIMEOUT, call) => result,
    };
    let error = match result {
        Ok(Ok(value)) => return Ok(value),
        Ok(Err(status)) => status.to_string(),
        Err(_) => format!("the control plane has sent no data for {} s", CHUNK_TIMEOUT.as_secs()),
    };
    Err(AssetError::Failed(error).into())
}
