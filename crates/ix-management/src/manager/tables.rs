use ix_control::v1::{TableStatus, TableUpdate, function_message::Message, table_status::State};
use ix_core::{Running, TableResult, TableRow};

#[derive(Default)]
pub struct Tables {
    /// The newest update that was applied and not reported yet.
    applied: Option<u64>,
}

impl Tables {
    pub fn update<Params: Clone + Send + 'static>(
        &mut self,
        running: &mut Running<Params>,
        update: &TableUpdate,
    ) -> Vec<Message> {
        let &TableUpdate { version, time, snapshot, .. } = update;
        let rows: Vec<TableRow> =
            update.rows.iter().map(|row| TableRow { table: &row.table, index: row.index, value: &row.value }).collect();
        match running.update_tables(ix_core::TableUpdate { version, time, snapshot, rows: &rows }) {
            Ok(TableResult::Applied) => {
                self.applied = Some(version);
                Vec::new()
            }
            Ok(TableResult::Ignored) => Vec::new(),
            Err(error) => {
                tracing::warn!("table update {version}: {error}");
                // The versions in the messages are in ascending order.
                let applied = self.take_status();
                applied.into_iter().chain([message(version, State::Rejected, error.to_string())]).collect()
            }
        }
    }

    pub fn has_status(&self) -> bool {
        self.applied.is_some()
    }

    pub fn take_status(&mut self) -> Option<Message> {
        self.applied.take().map(|version| message(version, State::Applied, String::new()))
    }
}

fn message(version: u64, state: State, error: String) -> Message {
    Message::Tables(TableStatus { version, state: state.into(), error })
}
