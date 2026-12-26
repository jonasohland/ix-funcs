use ix_proto::{InvalidField, ToNative, convert, v1::Rational};
use prost::Message;

use super::{contents::MAX_CHANGED, sender::MAX_UPDATE_ROWS, *};
use crate::Result;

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

unsafe impl ToNative for Gain {
    type Native = NativeGain;

    fn write_native(&self, native: &mut NativeGain) -> Result<(), InvalidField> {
        let value = convert::number(self.value.unwrap_or(7), None, Some(1e6), "value")?;
        *native = NativeGain { value, double: u64::from(value) * 2, padding: 1 };
        Ok(())
    }
}

const A: Table<NativeGain> = Table { id: TableId(0), row: PhantomData };
const B: Table<NativeGain> = Table { id: TableId(1), row: PhantomData };

const FORBIDDEN: u32 = 999_999;

fn check(row: &NativeGain) -> Result<(), InvalidField> {
    if row.value == FORBIDDEN { Err(InvalidField::new("value", "is forbidden")) } else { Ok(()) }
}

fn definitions(row_count: u32) -> Vec<Arc<TableDefinition>> {
    ["a", "b"].map(|name| Arc::new(TableDefinition::new::<Gain>(name, row_count, check).unwrap())).into()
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
    ) -> Result<TableResult, InvalidField> {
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
            let current = copy.contents.tables[0].as_ptr::<u8>();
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
    let error = TableDefinition::new::<Rational>("rates", 1, |_| Ok(())).err().unwrap().to_string();
    assert!(error.contains("rates") && error.contains("numerator: is missing"), "{error}");
    assert!(TableDefinition::new::<Gain>("a", 0, check).is_err());
    let error = TableDefinition::new::<Gain>("a", 1, |_| Err(InvalidField::new("value", "is wrong"))).err().unwrap();
    assert!(error.to_string().contains("the default row of the table a is invalid: value: is wrong"), "{error}");
}

#[test]
fn checks_each_row() {
    let mut setup = Setup::new(3);
    let error = setup.try_update(1, true, &[("a", 0, 1), ("a", 2, FORBIDDEN)]).unwrap_err();
    assert_eq!(error.to_string(), "a[2].value: is forbidden");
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
