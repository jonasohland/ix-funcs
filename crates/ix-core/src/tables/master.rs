use std::sync::Arc;

use ix_proto::InvalidField;

use super::{
    TableDefinition, TableResult, TableRow, TableSender, TableUpdate,
    contents::{Contents, Update, UpdatedRow},
    memory::Memory,
};
use crate::Result;

/// The tables of an instance on the side of the management layer.
pub(crate) struct Master {
    definitions: Vec<Arc<TableDefinition>>,
    contents: Contents,
    pub(super) senders: Vec<TableSender>,
    /// There was no snapshot yet, or the last one was invalid.
    outdated: bool,
}

impl Master {
    pub fn new(definitions: Vec<Arc<TableDefinition>>, senders: Vec<TableSender>) -> Self {
        let contents = Contents::new(definitions.iter().map(|definition| &**definition));
        Self { definitions, contents, senders, outdated: true }
    }

    pub fn is_empty(&self) -> bool {
        self.definitions.is_empty()
    }

    /// Checks all rows, changes the tables and passes the new rows to the loops. If a row is invalid,
    /// nothing changes. Before the first snapshot and after an invalid one, updates are ignored.
    pub fn update(&mut self, new: TableUpdate) -> Result<TableResult, InvalidField> {
        let snapshot = new.snapshot;
        if self.outdated && !snapshot {
            return Ok(TableResult::Ignored);
        }
        let update = self.convert(new).inspect_err(|_| self.outdated |= snapshot)?;
        self.outdated = false;
        if snapshot {
            self.reset();
        }
        self.contents.apply(&update);
        for sender in &mut self.senders {
            if snapshot {
                sender.send_snapshot(&self.contents);
            } else {
                sender.send_update(&self.contents, &update);
            }
        }
        Ok(TableResult::Applied)
    }

    fn reset(&mut self) {
        for (table, definition) in self.contents.tables.iter_mut().zip(&self.definitions) {
            table.clone_from(&definition.defaults);
        }
    }

    pub fn has_old_copies(&self) -> bool {
        self.senders.iter().any(TableSender::has_old_copies)
    }

    pub fn collect(&mut self) {
        self.senders.iter_mut().for_each(TableSender::collect);
    }

    fn convert(&self, new: TableUpdate) -> Result<Update, InvalidField> {
        let TableUpdate { version, time, rows, .. } = new;
        if time != 0 {
            return Err(InvalidField::new("time", "only 0 is implemented"));
        }
        if version == 0 {
            return Err(InvalidField::new("version", "is 0"));
        }
        let mut updated = Vec::with_capacity(rows.len());
        let mut offset = 0;
        for (number, row) in rows.iter().enumerate() {
            let table = self.find_table(number, row)?;
            let size = self.definitions[table].row_size;
            updated.push(UpdatedRow { table, index: row.index, offset, size });
            offset += size;
        }
        let mut values = Memory::new(offset);
        for (row, &UpdatedRow { table, offset, .. }) in rows.iter().zip(&updated) {
            let path = format!("{}[{}]", row.table, row.index);
            (self.definitions[table].convert)(row.value, &path, &mut values, offset)?;
        }
        Ok(Update { version, sequence: self.contents.sequence + 1, rows: updated, values })
    }

    fn find_table(&self, number: usize, row: &TableRow) -> Result<usize, InvalidField> {
        let Some(table) = self.definitions.iter().position(|definition| definition.name == row.table) else {
            let reason = format!("the function has no table {}", row.table);
            return Err(InvalidField::new(format!("rows[{number}].table"), reason));
        };
        let row_count = self.definitions[table].row_count;
        if row.index as usize >= row_count {
            let reason = format!("the table has {row_count} rows");
            return Err(InvalidField::new(format!("{}[{}]", row.table, row.index), reason));
        }
        Ok(table)
    }
}
