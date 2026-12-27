use std::{
    collections::BTreeMap,
    time::{SystemTime, UNIX_EPOCH},
};

use ix_control::v1::{
    Chunk, DesiredState, FetchRequest, FunctionMessage, Registration, Row, TableUpdate, WatchRequest,
    function_message::Message,
};
use tokio::{
    sync::mpsc,
    time::{Instant, sleep_until},
};
use tonic::{Status, Streaming};

use crate::Step;

/// The largest size of a chunk in `control.proto`.
const MAX_CHUNK: usize = 1 << 20;

/// The connection of one function. Dropping it ends the connection.
pub struct Session {
    pub registration: Registration,
    pub(crate) states: mpsc::Sender<Result<DesiredState, Status>>,
    pub(crate) messages: Streaming<FunctionMessage>,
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

/// The call for the table updates of one instance. Dropping it ends the call.
pub struct Watch {
    pub request: WatchRequest,
    pub(crate) updates: mpsc::Sender<Result<TableUpdate, Status>>,
}

impl Watch {
    pub async fn send(&self, update: TableUpdate) -> Result<(), Status> {
        self.updates.send(Ok(update)).await.map_err(|_| Status::unavailable("the function has ended the call"))
    }

    /// Sends a snapshot with the rows of all steps up to now, and then the rows of each later step at its
    /// time. Returns when the function has ended the call.
    pub async fn send_rows(&self, steps: &[Step], start: Instant) -> Result<(), Status> {
        let elapsed = start.elapsed();
        let (old, later) = steps.split_at(steps.partition_point(|step| step.after <= elapsed));
        self.send_update(old, true).await?;
        for step in later.iter().filter(|step| !step.rows.is_empty()) {
            tokio::select! {
                () = sleep_until(start + step.after) => self.send_update(std::slice::from_ref(step), false).await?,
                () = self.closed() => return Ok(()),
            }
        }
        self.closed().await;
        Ok(())
    }

    async fn send_update(&self, steps: &[Step], snapshot: bool) -> Result<(), Status> {
        // Versions must increase, also after a restart of this program.
        let version = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64;
        let rows = newest_rows(steps);
        let kind = if snapshot { "a snapshot" } else { "an update" };
        tracing::info!("{}: sending {kind} with {} rows, version {version}", self.request.identity, rows.len());
        self.send(TableUpdate { version, snapshot, rows, ..TableUpdate::default() }).await
    }

    /// Waits until the function has ended the call.
    pub async fn closed(&self) {
        self.updates.closed().await;
    }
}

/// The last value of each row in the steps.
fn newest_rows(steps: &[Step]) -> Vec<Row> {
    let rows = steps.iter().flat_map(|step| &step.rows);
    let newest: BTreeMap<_, _> = rows.map(|row| ((&row.table, row.index), row)).collect();
    newest.into_values().cloned().collect()
}

/// The call for the data of an asset. Dropping it ends the call.
pub struct Fetch {
    pub request: FetchRequest,
    pub(crate) chunks: mpsc::Sender<Result<Chunk, Status>>,
}

impl Fetch {
    /// Sends a part of the data.
    pub async fn send(&self, data: &[u8]) -> Result<(), Status> {
        self.reply(Ok(Chunk { data: data.into() })).await
    }

    /// Sends the complete data and ends the call.
    pub async fn send_all(self, data: &[u8]) -> Result<(), Status> {
        for chunk in data.chunks(MAX_CHUNK) {
            self.send(chunk).await?;
        }
        Ok(())
    }

    pub async fn fail(self, status: Status) -> Result<(), Status> {
        self.reply(Err(status)).await
    }

    async fn reply(&self, chunk: Result<Chunk, Status>) -> Result<(), Status> {
        self.chunks.send(chunk).await.map_err(|_| Status::unavailable("the function has ended the call"))
    }

    /// Waits until the function has ended the call.
    pub async fn closed(&self) {
        self.chunks.closed().await;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn row(table: &str, index: u32, value: u8) -> Row {
        Row { table: table.into(), index, value: vec![value] }
    }

    #[test]
    fn a_snapshot_has_the_last_value_of_each_row() {
        let step = |rows| Step { after: Duration::ZERO, state: None, rows };
        let steps = [
            step(vec![row("a", 1, 1), row("b", 1, 2), row("a", 0, 3)]),
            step(vec![]),
            step(vec![row("a", 1, 4), row("a", 2, 5), row("a", 2, 6)]),
        ];
        assert_eq!(newest_rows(&steps), [row("a", 0, 3), row("a", 1, 4), row("a", 2, 6), row("b", 1, 2)]);
        assert_eq!(newest_rows(&steps[2..]), [row("a", 1, 4), row("a", 2, 6)]);
        assert!(newest_rows(&[]).is_empty());
    }
}
