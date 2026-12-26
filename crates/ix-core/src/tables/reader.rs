use std::{
    any::{TypeId, type_name},
    sync::Arc,
};

use super::{
    Table, TableDefinition, TableId,
    contents::{Changed, Contents, TableCopy, Update},
};
use crate::{
    exchange::{Exchange, Object},
    queue::Receiver,
};

/// The tables of a loop. They only change between two ticks.
pub struct Tables {
    definitions: Vec<(TableId, Arc<TableDefinition>)>,
    current: Box<Object<TableCopy>>,
    /// Since the previous tick.
    changed: Vec<Changed>,
    copies: Arc<Exchange<TableCopy>>,
    updates: Receiver<Update>,
    /// The number of the last update in the last copy from the management layer.
    last_copy: u64,
    /// An update that comes after a copy that the loop has not taken yet.
    next: Option<Box<Update>>,
    first: bool,
}

impl Tables {
    pub(super) fn new(
        definitions: Vec<(TableId, Arc<TableDefinition>)>,
        copies: Arc<Exchange<TableCopy>>,
        updates: Receiver<Update>,
    ) -> Self {
        let contents = Contents::new(definitions.iter().map(|(_, definition)| &**definition));
        let changed = |definition: &TableDefinition| {
            let mut changed = Changed::new(definition, true);
            changed.indexes.reserve_exact(changed.limit);
            changed
        };
        Self {
            current: Object::new(TableCopy { contents, changed: Vec::new(), previous: 0 }),
            changed: definitions.iter().map(|(_, definition)| changed(definition)).collect(),
            definitions,
            copies,
            updates,
            last_copy: 0,
            next: None,
            first: true,
        }
    }

    /// The version of the last update. Is not 0 in a tick, unless the loop has no tables.
    pub fn version(&self) -> u64 {
        self.current.contents.version
    }

    fn position<Row: 'static>(&self, table: Table<Row>) -> usize {
        let position = self.definitions.iter().position(|(id, _)| *id == table.id);
        let position = position.expect("the loop does not have this table");
        assert!(
            self.definitions[position].1.row_type == TypeId::of::<Row>(),
            "the rows are not of the type {}",
            type_name::<Row>()
        );
        position
    }

    /// Panics if the loop does not have the table.
    pub fn rows<Row: 'static>(&self, table: Table<Row>) -> &[Row] {
        let position = self.position(table);
        let rows = self.current.contents.tables[position].as_ptr();
        // The definition has initialized all rows with this type, and updates have the same type.
        unsafe { std::slice::from_raw_parts(rows, self.definitions[position].1.row_count) }
    }

    /// The indexes of the rows that have changed since the previous tick. An index can be in the list
    /// several times. Is empty if all rows can have changed, which is always so in the first tick.
    pub fn changed<Row: 'static>(&self, table: Table<Row>) -> Option<&[u32]> {
        let changed = &self.changed[self.position(table)];
        (!changed.all).then_some(&changed.indexes)
    }

    #[cfg(feature = "native")]
    pub(crate) fn raw(&self) -> impl Iterator<Item = RawTable<'_>> {
        self.definitions.iter().zip(&self.current.contents.tables).zip(&self.changed).map(
            |(((_, definition), table), changed)| RawTable {
                rows: table.as_ptr(),
                row_count: definition.row_count as u32,
                changed: (!changed.all).then_some(&changed.indexes),
            },
        )
    }

    /// Whether the loop can start. It has no ticks before the first snapshot, so that no output is made
    /// from default rows.
    pub(crate) fn ready(&mut self) -> bool {
        if !self.definitions.is_empty() && self.version() == 0 {
            self.receive();
            return self.version() != 0;
        }
        true
    }

    /// Called by the loop at the start of a tick. Does not block, allocate or free memory.
    pub(crate) fn update(&mut self) {
        if self.definitions.is_empty() {
            return;
        }
        if !std::mem::take(&mut self.first) {
            for changed in &mut self.changed {
                changed.all = false;
                changed.indexes.clear();
            }
        }
        self.receive();
    }

    fn receive(&mut self) {
        let start = self.current.contents.sequence;
        loop {
            if let Some(copy) = self.copies.take() {
                self.replace(copy);
            }
            self.apply_updates(start);
            if self.next.is_none() {
                return;
            }
        }
    }

    fn replace(&mut self, copy: Box<Object<TableCopy>>) {
        let complete = copy.previous == self.last_copy;
        for (changed, new) in self.changed.iter_mut().zip(&copy.changed) {
            changed.all |= new.all || !complete;
            if !changed.all {
                new.indexes.iter().for_each(|index| changed.push(*index));
            }
        }
        self.last_copy = copy.contents.sequence;
        self.copies.give_back(std::mem::replace(&mut self.current, copy));
    }

    fn apply_updates(&mut self, start: u64) {
        while let Some(update) = self.next.take().or_else(|| self.updates.take()) {
            let sequence = self.current.contents.sequence;
            if update.sequence > sequence + 1 {
                // The updates between are in a copy, which was sent before this update.
                self.next = Some(update);
                return;
            }
            if update.sequence > sequence {
                self.current.contents.apply(&update);
            }
            // The rows of an older update can be in a copy that was taken in this tick.
            if update.sequence > start {
                update.rows.iter().for_each(|row| self.changed[row.table].push(row.index));
            }
            self.updates.give_back(update);
        }
    }
}

/// A table for the C API.
#[cfg(feature = "native")]
pub(crate) struct RawTable<'a> {
    pub rows: *const std::ffi::c_void,
    pub row_count: u32,
    pub changed: Option<&'a Vec<u32>>,
}
