//! Tables, whose rows the control plane changes one by one.

mod contents;
mod definition;
mod master;
mod memory;
mod reader;
mod sender;
#[cfg(test)]
mod tests;

use std::{marker::PhantomData, sync::Arc};

#[cfg(feature = "native")]
pub(crate) use self::reader::RawTable;
pub use self::reader::Tables;
pub(crate) use self::{definition::TableDefinition, master::Master, sender::TableSender};
use crate::{exchange::Exchange, queue::queue, wait::ThreadCounter};

/// The number of updates that a loop can be behind before it gets a complete copy.
const QUEUE_LENGTH: usize = 64;

/// Refers to a table of the same `Setup`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableId(pub(crate) usize);

/// Refers to a table of the same `Setup`. `Row` is the C struct of its rows.
#[derive(Debug)]
pub struct Table<Row> {
    id: TableId,
    row: PhantomData<fn() -> Row>,
}

impl<Row> Clone for Table<Row> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<Row> Copy for Table<Row> {}

impl<Row> Table<Row> {
    pub(crate) fn new(id: TableId) -> Self {
        Self { id, row: PhantomData }
    }

    pub fn id(self) -> TableId {
        self.id
    }
}

/// A changed row from the control plane.
#[derive(Clone, Copy, Debug)]
pub struct TableRow<'a> {
    pub table: &'a str,
    pub index: u32,
    /// The encoded message.
    pub value: &'a [u8],
}

/// Changes of the tables from the control plane.
#[derive(Clone, Copy, Debug)]
pub struct TableUpdate<'a> {
    /// Is passed on to the processors. Must not be 0.
    pub version: u64,
    /// TAI time in nanoseconds. Only 0 is implemented, which is the next tick.
    pub time: u64,
    /// Replaces all tables. Rows that are not in the update get their defaults.
    pub snapshot: bool,
    pub rows: &'a [TableRow<'a>],
}

/// What `Running::update_tables` has done with a valid update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableResult {
    Applied,
    /// There was no snapshot yet, or the last one was invalid.
    Ignored,
}

pub(crate) fn tables(
    definitions: Vec<(TableId, Arc<TableDefinition>)>,
    counter: ThreadCounter,
) -> (TableSender, Tables) {
    let copies = Arc::<Exchange<contents::TableCopy>>::default();
    let (sender, receiver) = queue(QUEUE_LENGTH);
    (TableSender::new(definitions.clone(), copies.clone(), sender, counter), Tables::new(definitions, copies, receiver))
}
