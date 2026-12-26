use std::time::Duration;

use ix_control::v1::{FetchRequest, control_client::ControlClient};
use ix_core::{AssetError, AssetLoader, LoadedAsset};
use tokio::{
    sync::oneshot,
    time::{Instant, timeout_at},
};
use tonic::{Status, transport::Endpoint};

use crate::task::unblock;

/// The longest time between two chunks of an asset.
const CHUNK_TIMEOUT: Duration = Duration::from_secs(10);
/// The lowest average rate of a transfer in bytes per second, after the first `CHUNK_TIMEOUT`.
const MIN_RATE: u64 = 1 << 20;

/// Is empty if the transfer was cancelled.
pub type Fetched = Option<Result<LoadedAsset, AssetError>>;

/// Gets the data of an asset on a separate connection and loads it.
pub struct Fetch {
    pub endpoint: Endpoint,
    pub request: FetchRequest,
    pub loader: AssetLoader,
}

impl Fetch {
    pub async fn run(self, cancelled: oneshot::Receiver<()>) -> Fetched {
        let end = Instant::now() + longest_time(self.loader.size() as u64);
        match self.load(Receiver { cancelled, end }).await {
            Ok(asset) => Some(Ok(asset)),
            Err(End::Error(error)) => Some(Err(error)),
            Err(End::Cancelled) => None,
        }
    }

    async fn load(self, mut receiver: Receiver) -> Result<LoadedAsset, End> {
        let Self { endpoint, request, mut loader } = self;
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
