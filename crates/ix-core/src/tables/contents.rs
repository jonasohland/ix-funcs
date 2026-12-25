use super::{definition::TableDefinition, memory::Memory};

/// If more rows have changed in one tick, all rows count as changed.
pub const MAX_CHANGED: usize = 4096;

/// The rows of several tables.
pub struct Contents {
    /// The version from the control plane.
    pub version: u64,
    /// Is incremented for each update. The loop uses it to find updates that it does not need.
    pub sequence: u64,
    pub tables: Vec<Memory>,
}

impl Contents {
    pub fn new<'a>(definitions: impl Iterator<Item = &'a TableDefinition>) -> Self {
        Self { version: 0, sequence: 0, tables: definitions.map(|definition| definition.defaults.clone()).collect() }
    }

    pub fn apply(&mut self, update: &Update) {
        self.apply_rows(update, &update.rows);
    }

    pub fn apply_rows(&mut self, update: &Update, rows: &[UpdatedRow]) {
        for row in rows {
            let target = row.index as usize * row.size;
            self.tables[row.table].copy_from(target, &update.values, row.offset, row.size);
        }
        self.version = update.version;
        self.sequence = update.sequence;
    }
}

/// The new rows of one update.
pub struct Update {
    pub version: u64,
    pub sequence: u64,
    pub rows: Vec<UpdatedRow>,
    pub values: Memory,
}

#[derive(Clone, Copy)]
pub struct UpdatedRow {
    /// The position of the table.
    pub table: usize,
    pub index: u32,
    /// The offset of the row in `Update::values`.
    pub offset: usize,
    pub size: usize,
}

/// Rows of a table that have changed.
pub struct Changed {
    pub all: bool,
    pub indexes: Vec<u32>,
    pub limit: usize,
}

impl Changed {
    pub fn new(definition: &TableDefinition, all: bool) -> Self {
        Self { all, indexes: Vec::new(), limit: definition.row_count.min(MAX_CHANGED) }
    }

    pub fn push(&mut self, index: u32) {
        if self.indexes.len() < self.limit {
            self.indexes.push(index);
        } else {
            self.all = true;
        }
    }
}

/// All tables of a loop.
pub struct TableCopy {
    pub contents: Contents,
    /// The changes in the updates that were not sent through the queue since the previous copy.
    pub changed: Vec<Changed>,
    /// The number of the last update in the previous copy. If the loop has not taken that copy, it
    /// does not know all changes.
    pub previous: u64,
}
