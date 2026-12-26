use std::{future::poll_fn, pin::Pin, task::Poll, time::Duration};

use ix_control::v1::{FetchRequest, control_client::ControlClient};
use ix_core::{AssetError, AssetLoader, LoadedAsset};
use tokio::{
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, timeout_at},
};
use tonic::{Status, transport::Endpoint};

use crate::task::{result, unblock};

/// The longest time between two chunks of an asset.
const CHUNK_TIMEOUT: Duration = Duration::from_secs(10);
/// The lowest average rate of a transfer in bytes per second, after the first `CHUNK_TIMEOUT`.
const MIN_RATE: u64 = 1 << 20;

/// Is empty if the transfer was cancelled.
type Transferred = Option<Result<LoadedAsset, AssetError>>;

/// The transfer of an asset. Dropping it cancels the transfer.
pub struct Transfer {
    task: JoinHandle<Transferred>,
    cancel: Option<oneshot::Sender<()>>,
}

impl Transfer {
    pub fn start(endpoint: Endpoint, request: FetchRequest, size: u64, loader: AssetLoader) -> Self {
        let (cancel, cancelled) = oneshot::channel();
        let task = tokio::spawn(async move {
            let receiver = Receiver { cancelled, end: Instant::now() + longest_time(size) };
            match fetch(endpoint, request, loader, receiver).await {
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

/// Waits until one of the transfers has ended, and removes it.
pub async fn transferred<Key>(transfers: &mut Vec<(Key, Transfer)>) -> (Key, Transferred) {
    poll_fn(|context| {
        for index in 0..transfers.len() {
            if let Poll::Ready(ended) = Pin::new(&mut transfers[index].1.task).poll(context) {
                return Poll::Ready((transfers.remove(index).0, result(ended)));
            }
        }
        Poll::Pending
    })
    .await
}

fn longest_time(size: u64) -> Duration {
    CHUNK_TIMEOUT + Duration::from_secs(size.div_ceil(MIN_RATE))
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
    mut receiver: Receiver,
) -> Result<LoadedAsset, End> {
    let call = async {
        let channel = endpoint.connect().await.map_err(|error| Status::unavailable(error.to_string()))?;
        ControlClient::new(channel).fetch(request).await
    };
    let mut chunks = receiver.receive(call).await?.into_inner();
    while let Some(chunk) = receiver.receive(chunks.message()).await? {
        loader = unblock(move || loader.write(&chunk.data).map(|()| loader)).await?;
    }
    Ok(unblock(move || loader.finish()).await?)
}

/// Waits for the control plane.
struct Receiver {
    cancelled: oneshot::Receiver<()>,
    /// The time at which the transfer must be complete.
    end: Instant,
}

impl Receiver {
    async fn receive<T>(&mut self, call: impl Future<Output = Result<T, Status>>) -> Result<T, End> {
        let chunk_end = Instant::now() + CHUNK_TIMEOUT;
        let result = tokio::select! {
            _ = &mut self.cancelled => return Err(End::Cancelled),
            result = timeout_at(chunk_end.min(self.end), call) => result,
        };
        let error = match result {
            Ok(Ok(value)) => return Ok(value),
            Ok(Err(status)) => status.to_string(),
            Err(_) if self.end < chunk_end => format!("the transfer is slower than {MIN_RATE} bytes per second"),
            Err(_) => format!("the control plane has sent no data for {} s", CHUNK_TIMEOUT.as_secs()),
        };
        Err(AssetError::Failed(error).into())
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::sleep;

    use super::*;

    /// Receives a chunk after each period until there is an error.
    async fn error_after(period: Duration, size: u64) -> (Duration, String) {
        let start = Instant::now();
        let (_cancel, cancelled) = oneshot::channel();
        let mut receiver = Receiver { cancelled, end: start + longest_time(size) };
        loop {
            let chunk = async {
                sleep(period).await;
                Ok(())
            };
            match receiver.receive(chunk).await {
                Ok(()) => {}
                Err(End::Error(error)) => return (start.elapsed(), error.to_string()),
                Err(End::Cancelled) => panic!("the transfer is not cancelled"),
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn ends_a_transfer_that_is_too_slow() {
        let (time, error) = error_after(Duration::from_secs(11), 100 << 20).await;
        assert_eq!((time.as_secs(), &*error), (10, "the control plane has sent no data for 10 s"));
        let (time, error) = error_after(Duration::from_secs(9), 20 << 20).await;
        assert_eq!((time.as_secs(), &*error), (30, "the transfer is slower than 1048576 bytes per second"));
    }
}
