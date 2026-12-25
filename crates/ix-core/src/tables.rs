//! Tables, whose rows the control plane changes one by one.

use std::{
    any::{TypeId, type_name},
    marker::PhantomData,
    mem::{MaybeUninit, align_of, size_of},
    sync::Arc,
};

use ix_proto::{InvalidField, ToNative};
use prost::Message;

use crate::{
    Error, Result,
    exchange::{Exchange, Object},
    processor::TableSlot,
    queue::{Receiver, Sender, queue},
};

/// The number of updates that a loop can be behind before it gets a complete copy.
const QUEUE_LENGTH: usize = 64;
/// The loop copies the rows of an update, so larger updates are sent as a complete copy.
const MAX_UPDATE_ROWS: usize = 256;
/// If more rows have changed in one tick, all rows count as changed.
const MAX_CHANGED: usize = 4096;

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

/// Memory for C structs of any type. The words can have padding of the structs, which is not
/// initialized.
#[derive(Clone)]
struct Memory(Vec<MaybeUninit<u64>>);

impl Memory {
    fn new(size: usize) -> Self {
        Self(vec![MaybeUninit::zeroed(); size.div_ceil(size_of::<u64>())])
    }

    /// Copies one struct. The offsets are in bytes.
    fn copy_from(&mut self, offset: usize, source: &Self, source_offset: usize, size: usize) {
        assert!(offset + size <= size_of_val(&*self.0) && source_offset + size <= size_of_val(&*source.0));
        unsafe {
            let target = self.0.as_mut_ptr().cast::<MaybeUninit<u8>>().add(offset);
            target.copy_from_nonoverlapping(source.0.as_ptr().cast::<MaybeUninit<u8>>().add(source_offset), size);
        }
    }

    fn write<T: Copy>(&mut self, offset: usize, value: T) {
        assert!(offset + size_of::<T>() <= size_of_val(&*self.0));
        unsafe { self.0.as_mut_ptr().byte_add(offset).cast::<T>().write_unaligned(value) };
    }
}

pub(crate) struct Definition {
    pub name: String,
    row_type: TypeId,
    row_size: usize,
    row_count: usize,
    /// All rows with their defaults.
    defaults: Memory,
    /// Converts an encoded message, whose path is in the second argument, and writes the C struct
    /// to an offset in the memory.
    convert: fn(&[u8], &str, &mut Memory, usize) -> std::result::Result<(), InvalidField>,
}

impl Definition {
    pub fn new<M>(name: &str, row_count: u32) -> Result<Self>
    where
        M: Message + Default + ToNative<Native: 'static>,
    {
        const { assert!(align_of::<M::Native>() <= align_of::<u64>() && size_of::<M::Native>() > 0) };
        if row_count == 0 {
            return Err(Error::Setup(format!("the table {name} has no rows")));
        }
        let default = M::default().to_native().map_err(|error| {
            Error::Setup(format!("a field in the rows of the table {name} has no default: {error}"))
        })?;
        let (row_size, row_count) = (size_of::<M::Native>(), row_count as usize);
        let mut defaults = Memory::new(row_size * row_count);
        (0..row_count).for_each(|index| defaults.write(index * row_size, default));
        Ok(Self {
            name: name.into(),
            row_type: TypeId::of::<M::Native>(),
            row_size,
            row_count,
            defaults,
            convert: |value, path, memory, offset| {
                let message = M::decode(value).map_err(|error| InvalidField::new(path, error.to_string()))?;
                memory.write(offset, message.to_native().map_err(|error| error.within(path))?);
                Ok(())
            },
        })
    }

    pub fn slot(&self) -> TableSlot {
        TableSlot { name: self.name.clone(), row_size: self.row_size }
    }
}

/// The rows of several tables.
struct Contents {
    /// The version from the control plane.
    version: u64,
    /// Is incremented for each update. The loop uses it to find updates that it does not need.
    sequence: u64,
    tables: Vec<Memory>,
}

/// The new rows of one update.
struct Update {
    version: u64,
    sequence: u64,
    /// The position of the table, the index of the row, and the offset of the row in `values`.
    rows: Vec<(usize, u32, usize)>,
    values: Memory,
}

/// The tables of an instance on the side of the management layer.
pub(crate) struct Master {
    definitions: Vec<Arc<Definition>>,
    contents: Contents,
    /// There was no snapshot yet, or the last one was invalid.
    outdated: bool,
}

impl Master {
    pub fn new(definitions: Vec<Arc<Definition>>) -> Self {
        let tables = definitions.iter().map(|definition| definition.defaults.clone()).collect();
        Self { definitions, contents: Contents { version: 0, sequence: 0, tables }, outdated: true }
    }

    pub fn is_empty(&self) -> bool {
        self.definitions.is_empty()
    }

    /// Checks all rows, changes the tables and passes the new rows to the loops. If a row is invalid,
    /// nothing changes. Before the first snapshot and after an invalid one, updates are ignored.
    pub fn update<'a>(
        &mut self,
        new: TableUpdate,
        loops: impl Iterator<Item = &'a mut TableSender>,
    ) -> std::result::Result<TableResult, InvalidField> {
        let TableUpdate { version, snapshot, .. } = new;
        if self.outdated && !snapshot {
            return Ok(TableResult::Ignored);
        }
        let update = self.convert(new).inspect_err(|_| self.outdated |= snapshot)?;
        self.outdated = false;
        if snapshot {
            for (table, definition) in self.contents.tables.iter_mut().zip(&self.definitions) {
                table.clone_from(&definition.defaults);
            }
        }
        for &(table, index, offset) in &update.rows {
            let size = self.definitions[table].row_size;
            self.contents.tables[table].copy_from(index as usize * size, &update.values, offset, size);
        }
        self.contents.version = version;
        self.contents.sequence = update.sequence;
        for sender in loops {
            sender.send(&self.definitions, &self.contents, &update, snapshot);
        }
        Ok(TableResult::Applied)
    }

    fn convert(&self, new: TableUpdate) -> std::result::Result<Update, InvalidField> {
        let TableUpdate { version, time, rows, .. } = new;
        if time != 0 {
            return Err(InvalidField::new("time", "only 0 is implemented"));
        }
        if version == 0 {
            return Err(InvalidField::new("version", "is 0"));
        }
        let mut positions = Vec::with_capacity(rows.len());
        let mut size = 0;
        for (number, row) in rows.iter().enumerate() {
            let Some(table) = self.definitions.iter().position(|definition| definition.name == row.table) else {
                let reason = format!("the function has no table {}", row.table);
                return Err(InvalidField::new(format!("rows[{number}].table"), reason));
            };
            let definition = &self.definitions[table];
            if row.index as usize >= definition.row_count {
                let reason = format!("the table has {} rows", definition.row_count);
                return Err(InvalidField::new(format!("{}[{}]", row.table, row.index), reason));
            }
            positions.push((table, row.index, size));
            size += definition.row_size;
        }
        let mut values = Memory::new(size);
        for (row, &(table, _, offset)) in rows.iter().zip(&positions) {
            let path = format!("{}[{}]", row.table, row.index);
            (self.definitions[table].convert)(row.value, &path, &mut values, offset)?;
        }
        Ok(Update { version, sequence: self.contents.sequence + 1, rows: positions, values })
    }
}

/// Rows of a table that have changed.
struct Changed {
    all: bool,
    indexes: Vec<u32>,
    limit: usize,
}

impl Changed {
    fn new(definition: &Definition, all: bool) -> Self {
        Self { all, indexes: Vec::new(), limit: definition.row_count.min(MAX_CHANGED) }
    }

    fn push(&mut self, index: u32) {
        if self.indexes.len() < self.limit {
            self.indexes.push(index);
        } else {
            self.all = true;
        }
    }
}

/// All tables of a loop.
struct TableCopy {
    contents: Contents,
    /// The changes in the updates that were not sent through the queue since the previous copy.
    changed: Vec<Changed>,
    /// The number of the last update in the previous copy. If the loop has not taken that copy, it
    /// does not know all changes.
    previous: u64,
}

/// Passes updates to one loop.
pub(crate) struct TableSender {
    /// The tables of the loop.
    ids: Vec<TableId>,
    copies: Arc<Exchange<TableCopy>>,
    updates: Sender<Update>,
    /// The number of the last update in the newest copy.
    last_copy: u64,
    /// The number of copies that the loop has not returned.
    copy_count: usize,
}

impl TableSender {
    fn send(&mut self, definitions: &[Arc<Definition>], contents: &Contents, update: &Update, snapshot: bool) {
        if self.ids.is_empty() {
            return;
        }
        let position = |table: usize| self.ids.iter().position(|id| id.0 == table);
        let own = || update.rows.iter().filter_map(|&(table, index, offset)| Some((position(table)?, index, offset)));
        let size_of_row = |position: usize| definitions[self.ids[position].0].row_size;
        let count = own().count();
        if !snapshot && count <= MAX_UPDATE_ROWS && self.updates.has_room() {
            let mut values = Memory::new(own().map(|(position, ..)| size_of_row(position)).sum());
            let mut rows = Vec::with_capacity(count);
            let mut target = 0;
            for (position, index, offset) in own() {
                let size = size_of_row(position);
                values.copy_from(target, &update.values, offset, size);
                rows.push((position, index, target));
                target += size;
            }
            let update = Update { version: update.version, sequence: update.sequence, rows, values };
            self.updates.send(Box::new(update));
            return;
        }

        // A loop without ticks does not take the copy, so its next update only costs its own rows. The
        // loop never waits for a copy that is changed here, because no update after it is in the queue.
        if !snapshot
            && self.last_copy + 1 == update.sequence
            && let Some(mut copy) = self.copies.take()
        {
            for (position, index, offset) in own() {
                let size = size_of_row(position);
                copy.contents.tables[position].copy_from(index as usize * size, &update.values, offset, size);
                copy.changed[position].push(index);
            }
            copy.contents.version = update.version;
            copy.contents.sequence = update.sequence;
            self.copies.send(copy);
            self.last_copy = update.sequence;
            return;
        }

        let mut changed: Vec<Changed> = self.ids.iter().map(|id| Changed::new(&definitions[id.0], snapshot)).collect();
        if !snapshot {
            own().for_each(|(position, index, _)| changed[position].push(index));
        }
        let tables = self.ids.iter().map(|id| contents.tables[id.0].clone()).collect();
        let contents = Contents { version: contents.version, sequence: contents.sequence, tables };
        self.collect();
        let replaced = self.copies.send(Object::new(TableCopy { contents, changed, previous: self.last_copy }));
        self.copy_count += usize::from(replaced.is_none());
        self.last_copy = update.sequence;
    }

    pub fn has_old_copies(&self) -> bool {
        self.copy_count > 0
    }

    pub fn collect(&mut self) {
        self.copy_count -= self.copies.collect();
    }
}

/// The tables of a loop. They only change between two ticks.
pub struct Tables {
    definitions: Vec<(TableId, Arc<Definition>)>,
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

pub(crate) fn tables(definitions: Vec<(TableId, Arc<Definition>)>) -> (TableSender, Tables) {
    let copies = Arc::<Exchange<TableCopy>>::default();
    let (sender, updates) = queue(QUEUE_LENGTH);
    let sender = TableSender {
        ids: definitions.iter().map(|(id, _)| *id).collect(),
        copies: copies.clone(),
        updates: sender,
        last_copy: 0,
        copy_count: 0,
    };
    let tables = definitions.iter().map(|(_, definition)| definition.defaults.clone()).collect();
    let contents = Contents { version: 0, sequence: 0, tables };
    let changed = |definition: &Definition| {
        let mut changed = Changed::new(definition, true);
        changed.indexes.reserve_exact(changed.limit);
        changed
    };
    let tables = Tables {
        current: Object::new(TableCopy { contents, changed: Vec::new(), previous: 0 }),
        changed: definitions.iter().map(|(_, definition)| changed(definition)).collect(),
        definitions,
        copies,
        updates,
        last_copy: 0,
        next: None,
        first: true,
    };
    (sender, tables)
}

impl Tables {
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
        let rows = self.current.contents.tables[position].0.as_ptr().cast();
        // The definition has initialized all rows with this type, and updates have the same type.
        unsafe { std::slice::from_raw_parts(rows, self.definitions[position].1.row_count) }
    }

    /// The indexes of the rows that have changed since the previous tick. An index can be in the list
    /// several times. Is empty if all rows can have changed, which is always so in the first tick.
    pub fn changed<Row: 'static>(&self, table: Table<Row>) -> Option<&[u32]> {
        let changed = &self.changed[self.position(table)];
        (!changed.all).then_some(&changed.indexes)
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn raw(&self) -> impl Iterator<Item = RawTable<'_>> {
        self.definitions.iter().zip(&self.current.contents.tables).zip(&self.changed).map(
            |(((_, definition), table), changed)| RawTable {
                rows: table.0.as_ptr().cast(),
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
            while let Some(update) = self.next.take().or_else(|| self.updates.take()) {
                let sequence = self.current.contents.sequence;
                if update.sequence > sequence + 1 {
                    // The updates between are in a copy, which was sent before this update.
                    self.next = Some(update);
                    break;
                }
                if update.sequence > sequence {
                    self.apply(&update);
                }
                // The rows of an older update can be in a copy that was taken in this tick.
                if update.sequence > start {
                    update.rows.iter().for_each(|&(position, index, _)| self.changed[position].push(index));
                }
                self.updates.give_back(update);
            }
            if self.next.is_none() {
                return;
            }
        }
    }

    fn apply(&mut self, update: &Update) {
        let contents = &mut self.current.contents;
        for &(position, index, offset) in &update.rows {
            let size = self.definitions[position].1.row_size;
            contents.tables[position].copy_from(index as usize * size, &update.values, offset, size);
        }
        contents.version = update.version;
        contents.sequence = update.sequence;
    }
}

/// A table for the C API.
#[cfg(feature = "gpu")]
pub(crate) struct RawTable<'a> {
    pub rows: *const std::ffi::c_void,
    pub row_count: u32,
    pub changed: Option<&'a Vec<u32>>,
}

#[cfg(test)]
mod tests {
    use ix_proto::{convert, v1::Rational};

    use super::*;

    #[derive(Clone, PartialEq, prost::Message)]
    struct Gain {
        #[prost(uint32, optional, tag = "1")]
        value: Option<u32>,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    #[repr(C)]
    struct NativeGain {
        value: u32,
        double: u64,
        padding: u8,
    }

    impl ToNative for Gain {
        type Native = NativeGain;

        fn to_native(&self) -> std::result::Result<NativeGain, InvalidField> {
            let value = convert::number(self.value.unwrap_or(7), None, Some(1e6), "value")?;
            Ok(NativeGain { value, double: u64::from(value) * 2, padding: 1 })
        }
    }

    const A: Table<NativeGain> = Table { id: TableId(0), row: PhantomData };
    const B: Table<NativeGain> = Table { id: TableId(1), row: PhantomData };

    fn definitions(row_count: u32) -> Vec<Arc<Definition>> {
        ["a", "b"].map(|name| Arc::new(Definition::new::<Gain>(name, row_count).unwrap())).into()
    }

    fn encode(value: u32) -> Vec<u8> {
        Gain { value: Some(value) }.encode_to_vec()
    }

    struct Setup {
        master: Master,
        sender: TableSender,
        tables: Tables,
    }

    impl Setup {
        fn new(row_count: u32) -> Self {
            let definitions = definitions(row_count);
            let own = definitions.iter().enumerate().map(|(id, definition)| (TableId(id), definition.clone()));
            let (sender, tables) = tables(own.collect());
            Self { master: Master::new(definitions), sender, tables }
        }

        fn try_update(
            &mut self,
            version: u64,
            snapshot: bool,
            rows: &[(&str, u32, u32)],
        ) -> std::result::Result<TableResult, InvalidField> {
            let values: Vec<Vec<u8>> = rows.iter().map(|row| encode(row.2)).collect();
            let rows: Vec<TableRow> =
                rows.iter().zip(&values).map(|(&(table, index, _), value)| TableRow { table, index, value }).collect();
            let update = TableUpdate { version, time: 0, snapshot, rows: &rows };
            self.master.update(update, [&mut self.sender].into_iter())
        }

        fn update(&mut self, version: u64, snapshot: bool, rows: &[(&str, u32, u32)]) {
            assert_eq!(self.try_update(version, snapshot, rows).unwrap(), TableResult::Applied);
        }

        fn values(&self, table: Table<NativeGain>) -> Vec<u32> {
            let rows = self.tables.rows(table);
            assert!(rows.iter().all(|row| row.double == u64::from(row.value) * 2));
            rows.iter().map(|row| row.value).collect()
        }
    }

    #[test]
    fn applies_updates_and_snapshots() {
        let mut setup = Setup::new(3);
        setup.tables.update();
        assert_eq!((setup.tables.version(), setup.values(A)), (0, vec![7; 3]));
        assert_eq!(setup.tables.changed(A), None);

        setup.update(5, true, &[("a", 1, 10)]);
        setup.tables.update();
        assert_eq!((setup.tables.version(), setup.values(A)), (5, vec![7, 10, 7]));
        assert_eq!(setup.tables.changed(A), None);

        setup.update(6, false, &[("a", 0, 1), ("b", 2, 2)]);
        setup.update(8, false, &[("a", 2, 3), ("a", 0, 4)]);
        assert_eq!(setup.tables.version(), 5);
        setup.tables.update();
        assert_eq!((setup.tables.version(), setup.values(A), setup.values(B)), (8, vec![4, 10, 3], vec![7, 7, 2]));
        assert_eq!(setup.tables.changed(A), Some(&[0, 2, 0][..]));
        assert_eq!(setup.tables.changed(B), Some(&[2][..]));

        setup.tables.update();
        assert_eq!(setup.tables.changed(A), Some(&[][..]));

        setup.update(9, true, &[("b", 0, 1)]);
        setup.update(10, false, &[("b", 1, 2)]);
        setup.tables.update();
        assert_eq!((setup.tables.version(), setup.values(A), setup.values(B)), (10, vec![7; 3], vec![1, 2, 7]));
    }

    #[test]
    fn an_invalid_row_changes_nothing() {
        let mut setup = Setup::new(3);
        setup.update(1, true, &[("a", 0, 1)]);
        for (rows, message) in [
            ([("a", 0, 2), ("a", 1, 2_000_000)], "a[1].value: 2000000 is above the maximum 1000000"),
            ([("a", 0, 2), ("b", 3, 0)], "b[3]: the table has 3 rows"),
            ([("a", 0, 2), ("c", 0, 0)], "rows[1].table: the function has no table c"),
        ] {
            assert_eq!(setup.try_update(2, false, &rows).unwrap_err().to_string(), message);
        }
        assert_eq!(setup.try_update(0, false, &[]).unwrap_err().to_string(), "version: is 0");
        let row = TableRow { table: "a", index: 0, value: &[0xff] };
        assert_eq!(
            setup
                .master
                .update(TableUpdate { version: 2, time: 0, snapshot: false, rows: &[row] }, [].into_iter())
                .unwrap_err()
                .path,
            "a[0]"
        );

        setup.update(3, false, &[("a", 2, 5)]);
        setup.tables.update();
        assert_eq!((setup.tables.version(), setup.values(A)), (3, vec![1, 7, 5]));
    }

    #[test]
    fn a_loop_without_ticks_gets_a_copy() {
        let mut setup = Setup::new(3);
        setup.update(1, true, &[]);
        for version in 2..=200 {
            setup.update(version, false, &[("a", version as u32 % 3, version as u32)]);
        }
        setup.tables.update();
        assert_eq!((setup.tables.version(), setup.values(A)), (200, vec![198, 199, 200]));
        assert_eq!(setup.tables.changed(A), None);
        setup.update(201, false, &[("a", 0, 201)]);
        setup.tables.update();
        assert_eq!(setup.values(A), [201, 199, 200]);
        assert_eq!(setup.tables.changed(A), Some(&[0][..]));
    }

    #[test]
    fn updates_of_a_loop_without_ticks_change_the_same_copy() {
        let mut setup = Setup::new(1000);
        setup.update(1, true, &[]);
        setup.tables.update();
        setup.tables.update();
        let mut address = None;
        for version in 2..=500 {
            setup.update(version, false, &[("a", version as u32, 1)]);
            if version > 1 + QUEUE_LENGTH as u64 {
                let copy = setup.sender.copies.take().unwrap();
                let current = copy.contents.tables[0].0.as_ptr();
                assert_eq!(*address.get_or_insert(current), current);
                setup.sender.copies.send(copy);
            }
        }
        setup.tables.update();
        assert_eq!(setup.tables.version(), 500);
        let mut changed = setup.tables.changed(A).unwrap().to_vec();
        changed.sort();
        assert_eq!(changed, (2..=500).collect::<Vec<_>>());
        assert_eq!(setup.tables.changed(B), Some(&[][..]));
        assert_eq!(setup.values(A).iter().filter(|value| **value == 1).count(), 499);

        assert!(setup.sender.has_old_copies());
        setup.sender.collect();
        assert!(!setup.sender.has_old_copies());
    }

    #[test]
    fn all_rows_have_changed_if_a_copy_was_not_taken() {
        let mut setup = Setup::new(1000);
        setup.update(1, true, &[]);
        setup.tables.update();
        setup.update(2, true, &[("a", 5, 1)]);
        setup.update(3, false, &[("a", 6, 1)]);
        let rows: Vec<_> = (100..400).map(|index| ("a", index, 1)).collect();
        setup.update(4, false, &rows);
        setup.tables.update();
        assert_eq!((setup.tables.version(), setup.tables.changed(A)), (4, None));
        assert_eq!(setup.values(A).iter().filter(|value| **value == 1).count(), 302);

        // A large update after small ones only has the changed rows.
        setup.update(5, false, &[("b", 7, 1)]);
        setup.update(6, false, &rows);
        setup.tables.update();
        assert_eq!(setup.tables.changed(A).unwrap().len(), 300);
        assert_eq!(setup.tables.changed(B), Some(&[7][..]));
    }

    #[test]
    fn is_ready_after_the_first_snapshot() {
        let mut setup = Setup::new(3);
        assert_eq!(setup.try_update(1, false, &[("a", 0, 1)]).unwrap(), TableResult::Ignored);
        assert!(!setup.tables.ready());
        setup.update(2, true, &[]);
        setup.update(3, false, &[("a", 0, 1)]);
        assert!(setup.tables.ready());
        // The first tick is after this, and all rows count as changed in it.
        setup.tables.update();
        assert_eq!((setup.tables.version(), setup.tables.changed(A)), (3, None));

        let (_, mut empty) = tables(Vec::new());
        assert!(empty.ready());
    }

    #[test]
    fn rejects_a_time() {
        let mut setup = Setup::new(3);
        setup.update(1, true, &[]);
        let update = TableUpdate { version: 2, time: 5, snapshot: false, rows: &[] };
        let error = setup.master.update(update, [&mut setup.sender].into_iter()).unwrap_err();
        assert_eq!(error.path, "time");
    }

    #[test]
    fn an_invalid_snapshot_needs_another_one() {
        let mut setup = Setup::new(3);
        setup.update(1, true, &[("a", 0, 1)]);
        assert!(setup.try_update(2, true, &[("a", 3, 1)]).is_err());
        assert_eq!(setup.try_update(3, false, &[("a", 1, 1)]).unwrap(), TableResult::Ignored);
        assert_eq!(setup.try_update(4, false, &[("a", 3, 1)]).unwrap(), TableResult::Ignored);
        setup.tables.update();
        assert_eq!((setup.tables.version(), setup.values(A)), (1, vec![1, 7, 7]));
        setup.update(5, true, &[("a", 2, 1)]);
        setup.update(6, false, &[("a", 1, 1)]);
        setup.tables.update();
        assert_eq!((setup.tables.version(), setup.values(A)), (6, vec![7, 1, 1]));
    }

    #[test]
    fn large_updates_are_complete() {
        let count = 3 * MAX_CHANGED as u32;
        let mut setup = Setup::new(count);
        setup.tables.update();
        let rows: Vec<_> = (0..count).map(|index| ("b", index, index)).collect();
        setup.update(1, true, &rows);
        setup.tables.update();
        assert_eq!(setup.values(B), (0..count).collect::<Vec<_>>());

        for (version, rows) in (2..).zip(rows.chunks(MAX_UPDATE_ROWS).take(20)) {
            setup.update(version, false, &rows.iter().map(|row| ("a", row.1, 1)).collect::<Vec<_>>());
        }
        setup.tables.update();
        assert_eq!(setup.tables.changed(A), None);
        assert_eq!(setup.tables.changed(B), Some(&[][..]));
        assert_eq!(setup.values(A).iter().filter(|value| **value == 1).count(), 20 * MAX_UPDATE_ROWS);
    }

    #[test]
    fn a_loop_only_has_its_own_tables() {
        let definitions = definitions(2);
        let (mut sender, mut tables) = tables(vec![(B.id, definitions[1].clone())]);
        let mut master = Master::new(definitions);
        for (version, table) in [(1, "a"), (2, "b"), (3, "a")] {
            let row = TableRow { table, index: 1, value: &encode(version as u32) };
            let update = TableUpdate { version, time: 0, snapshot: version == 1, rows: &[row] };
            master.update(update, [&mut sender].into_iter()).unwrap();
        }
        tables.update();
        assert_eq!((tables.version(), tables.rows(B)[1].value), (3, 2));
    }

    #[test]
    fn rejects_rows_without_defaults() {
        let error = Definition::new::<Rational>("rates", 1).err().unwrap().to_string();
        assert!(error.contains("rates") && error.contains("numerator: is missing"), "{error}");
        assert!(Definition::new::<Gain>("a", 0).is_err());
    }

    #[test]
    fn works_with_two_threads() {
        const LAST: u64 = 50_000;
        let Setup { mut master, mut sender, mut tables } = Setup::new(4);
        let reader = std::thread::spawn(move || {
            let mut last = 0;
            while last < LAST {
                tables.update();
                let version = tables.version();
                assert!(version >= last);
                // From this version on, each row has been written.
                if version >= 4 {
                    // Each update writes its version to one row in both tables.
                    for (row, (a, b)) in tables.rows(A).iter().zip(tables.rows(B)).enumerate() {
                        let expected = version - (version + 4 - row as u64) % 4;
                        assert_eq!((u64::from(a.value), a, a.double), (expected, b, expected * 2));
                    }
                }
                last = version;
            }
        });
        for version in 1..=LAST {
            let value = encode(version as u32);
            let row = |table| TableRow { table, index: (version % 4) as u32, value: &value };
            let rows = [row("a"), row("b")];
            let update = TableUpdate { version, time: 0, snapshot: version == 1, rows: &rows };
            master.update(update, [&mut sender].into_iter()).unwrap();
        }
        reader.join().unwrap();
    }
}
