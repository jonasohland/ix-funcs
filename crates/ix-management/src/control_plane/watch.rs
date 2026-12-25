use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use ix_control::v1::{TableUpdate, WatchRequest, control_client::ControlClient};
use tokio::{sync::mpsc, task::JoinHandle};
use tonic::{Status, Streaming, transport::Channel};

use crate::backoff::Backoff;

/// The number of table updates that are applied before other events are handled.
const MAX_UPDATES: usize = 16;

/// Gets the table updates of one instance. Dropping it ends the call.
pub struct Watch {
    /// Each update is complete, also if it was sent in several messages.
    updates: mpsc::Receiver<TableUpdate>,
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
        let task = tokio::spawn(run(client, request, revision.clone(), sender));
        Self { updates, revision, task }
    }

    /// Changes the revision for the next call.
    pub fn set_revision(&self, revision: u64) {
        self.revision.store(revision, Ordering::Relaxed);
    }
}

/// Waits for at least one update.
pub async fn next_updates(watch: &mut Option<(u64, Watch)>) -> Option<Vec<TableUpdate>> {
    let Some((_, watch)) = watch else { return std::future::pending().await };
    let mut updates = vec![watch.updates.recv().await?];
    updates.extend(std::iter::from_fn(|| watch.updates.try_recv().ok()).take(MAX_UPDATES - 1));
    Some(updates)
}

/// Calls again each time the stream ends.
async fn run(
    mut client: ControlClient<Channel>,
    mut request: WatchRequest,
    revision: Arc<AtomicU64>,
    updates: mpsc::Sender<TableUpdate>,
) {
    let mut backoff = Backoff::new();
    loop {
        request.revision = revision.load(Ordering::Relaxed);
        match forward(&mut client, &request, &updates, &mut backoff).await {
            Ok(()) => tracing::debug!("the control plane has ended the table updates"),
            Err(error) if backoff.is_first() => tracing::warn!("cannot get the table updates: {error}"),
            Err(error) => tracing::debug!("cannot get the table updates: {error}"),
        }
        tokio::time::sleep(backoff.next_delay()).await;
    }
}

async fn forward(
    client: &mut ControlClient<Channel>,
    request: &WatchRequest,
    updates: &mpsc::Sender<TableUpdate>,
    backoff: &mut Backoff,
) -> Result<(), Status> {
    let mut stream = client.watch(request.clone()).await?.into_inner();
    let mut has_snapshot = false;
    while let Some(update) = read_update(&mut stream).await? {
        has_snapshot |= update.snapshot;
        if !has_snapshot {
            return Err(Status::data_loss("the first update is not a snapshot"));
        }
        backoff.reset();
        if updates.send(update).await.is_err() {
            break;
        }
    }
    Ok(())
}

async fn read_update(stream: &mut Streaming<TableUpdate>) -> Result<Option<TableUpdate>, Status> {
    let Some(mut update) = stream.message().await? else { return Ok(None) };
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
    Ok(Some(update))
}
