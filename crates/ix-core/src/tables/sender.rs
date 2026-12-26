use std::sync::Arc;

use super::{
    TableDefinition, TableId,
    contents::{Changed, Contents, TableCopy, Update, UpdatedRow},
    memory::Memory,
};
use crate::{
    exchange::{Exchange, Object},
    queue::Sender,
    wait::ThreadCounter,
};

/// The loop copies the rows of an update, so larger updates are sent as a complete copy.
pub const MAX_UPDATE_ROWS: usize = 256;

/// Passes updates to one loop.
pub(crate) struct TableSender {
    /// The tables of the loop.
    definitions: Vec<(TableId, Arc<TableDefinition>)>,
    pub(super) copies: Arc<Exchange<TableCopy>>,
    updates: Sender<Update>,
    counter: ThreadCounter,
    /// The number of the last update in the newest copy.
    last_copy: u64,
    /// The number of copies that the loop has not returned.
    copy_count: usize,
}

impl TableSender {
    pub(super) fn new(
        definitions: Vec<(TableId, Arc<TableDefinition>)>,
        copies: Arc<Exchange<TableCopy>>,
        updates: Sender<Update>,
        counter: ThreadCounter,
    ) -> Self {
        Self { definitions, copies, updates, counter, last_copy: 0, copy_count: 0 }
    }

    pub(super) fn send_snapshot(&mut self, contents: &Contents) {
        if self.definitions.is_empty() {
            return;
        }
        self.send_copy(contents, self.new_changes(true));
        // The loop can be waiting for its first rows.
        self.counter.wake();
    }

    pub(super) fn send_update(&mut self, contents: &Contents, update: &Update) {
        if self.definitions.is_empty() {
            return;
        }
        let rows = self.own_rows(update);
        if self.queue_rows(update, &rows) || self.change_last_copy(update, &rows) {
            return;
        }
        let mut changed = self.new_changes(false);
        rows.iter().for_each(|row| changed[row.table].push(row.index));
        self.send_copy(contents, changed);
    }

    fn new_changes(&self, all: bool) -> Vec<Changed> {
        self.definitions.iter().map(|(_, definition)| Changed::new(definition, all)).collect()
    }

    fn own_rows(&self, update: &Update) -> Vec<UpdatedRow> {
        let position = |table: usize| self.definitions.iter().position(|(id, _)| id.0 == table);
        update.rows.iter().filter_map(|row| Some(UpdatedRow { table: position(row.table)?, ..*row })).collect()
    }

    fn queue_rows(&mut self, update: &Update, rows: &[UpdatedRow]) -> bool {
        if rows.len() > MAX_UPDATE_ROWS || !self.updates.has_room() {
            return false;
        }
        let mut values = Memory::new(rows.iter().map(|row| row.size).sum());
        let mut own = Vec::with_capacity(rows.len());
        let mut offset = 0;
        for row in rows {
            values.copy_from(offset, &update.values, row.offset, row.size);
            own.push(UpdatedRow { offset, ..*row });
            offset += row.size;
        }
        self.updates.send(Box::new(Update { version: update.version, sequence: update.sequence, rows: own, values }));
        true
    }

    /// A loop without ticks does not take the copy, so its next update only costs its own rows. The
    /// loop never waits for a copy that is changed here, because no update after it is in the queue.
    fn change_last_copy(&mut self, update: &Update, rows: &[UpdatedRow]) -> bool {
        if self.last_copy + 1 != update.sequence {
            return false;
        }
        let Some(mut copy) = self.copies.take() else { return false };
        copy.contents.apply_rows(update, rows);
        rows.iter().for_each(|row| copy.changed[row.table].push(row.index));
        self.copies.send(copy);
        self.last_copy = update.sequence;
        true
    }

    fn send_copy(&mut self, contents: &Contents, changed: Vec<Changed>) {
        let tables = self.definitions.iter().map(|(id, _)| contents.tables[id.0].clone()).collect();
        let contents = Contents { version: contents.version, sequence: contents.sequence, tables };
        let sequence = contents.sequence;
        self.collect();
        let replaced = self.copies.send(Object::new(TableCopy { contents, changed, previous: self.last_copy }));
        self.copy_count += usize::from(replaced.is_none());
        self.last_copy = sequence;
    }

    pub fn has_old_copies(&self) -> bool {
        self.copy_count > 0
    }

    pub fn collect(&mut self) {
        self.copy_count -= self.copies.collect();
    }
}
