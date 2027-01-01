//! Writes and reads entries in a temporary domain.

use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
    thread::{scope, sleep},
    time::{Duration, Instant},
};

use ix_packet_flow::{Config, Entry, EntryInfo, Error, Read, Reader, Writer};

const ID: &str = "5fbec3b1-1b0f-417d-9059-8b94a47197ed";
const KEYFRAME: EntryInfo =
    EntryInfo { presentation_time: 0, decoding_time: 0, keyframe: true, discontinuity: false, end_of_frame: true };
const OTHER: EntryInfo = EntryInfo { keyframe: false, ..KEYFRAME };

struct Domain(PathBuf);

impl Domain {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = PathBuf::from(format!("/dev/shm/ix-packet-flow-entries-{}-{count}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn create(&self, slot_count: u32) -> Writer {
        Writer::create(&self.0, ID, "", Config { slot_count, slot_size: 64 }).unwrap()
    }

    fn open(&self) -> Reader {
        Reader::open(&self.0, ID).unwrap()
    }
}

impl Drop for Domain {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Bytes that are different for each seed.
fn data(seed: u64, size: usize) -> Vec<u8> {
    (0..size as u64).map(|position| ((seed * 31 + position).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 56) as u8).collect()
}

fn read_entry(reader: &mut Reader) -> (Entry, Vec<u8>) {
    let mut buffer = Vec::new();
    match reader.read(&mut buffer).unwrap() {
        Read::Entry(entry) => (entry, buffer),
        other => panic!("{other:?} is not an entry"),
    }
}

fn read_other(reader: &mut Reader) -> Read {
    let mut buffer = vec![1];
    let result = reader.read(&mut buffer).unwrap();
    assert!(!matches!(result, Read::Entry(_)), "{result:?}");
    assert!(buffer.is_empty());
    result
}

#[test]
fn reads_what_was_written() {
    let domain = Domain::new();
    let mut writer = domain.create(4);
    let mut reader = domain.open();
    assert_eq!(read_other(&mut reader), Read::Pending);

    let info = EntryInfo {
        presentation_time: -5,
        decoding_time: i64::MIN,
        keyframe: false,
        discontinuity: true,
        end_of_frame: false,
    };
    writer.write(&data(1, 10), info).unwrap();
    writer.write(&[], KEYFRAME).unwrap();
    let (first, content) = read_entry(&mut reader);
    assert_eq!((first.index, first.info, content), (0, info, data(1, 10)));
    let (second, content) = read_entry(&mut reader);
    assert_eq!((second.index, second.info, content), (1, KEYFRAME, vec![]));
    assert!(first.commit_time > 0 && first.commit_time <= second.commit_time);
    assert_eq!(read_other(&mut reader), Read::Pending);
}

#[test]
fn reads_fragments_across_the_end_of_the_ring() {
    let domain = Domain::new();
    let mut writer = domain.create(5);
    assert_eq!(writer.max_entry_size(), 128);
    let mut reader = domain.open();
    let mut index = 0;
    for (seed, size) in (0..100).zip([128, 1, 64, 65, 127].into_iter().cycle()) {
        let content = data(seed, size);
        content.chunks(50).for_each(|part| writer.append(part).unwrap());
        writer.commit(OTHER);
        let (entry, copied) = read_entry(&mut reader);
        assert_eq!((entry.index, copied), (index, content));
        index += size.div_ceil(64) as u64;
    }
}

#[test]
fn reads_to_a_buffer_with_a_fixed_size() {
    let domain = Domain::new();
    let mut writer = domain.create(6);
    let mut reader = domain.open();
    let mut buffer = [0; 100];
    assert_eq!(reader.read_to(&mut buffer).unwrap(), (Read::Pending, 0));
    writer.write(&data(1, 100), KEYFRAME).unwrap();
    writer.write(&data(2, 101), OTHER).unwrap();
    writer.write(&data(3, 7), OTHER).unwrap();

    let (Read::Entry(entry), 100) = reader.read_to(&mut buffer).unwrap() else { panic!("the entry is not complete") };
    assert_eq!((entry.index, entry.info, &buffer[..]), (0, KEYFRAME, &data(1, 100)[..]));
    assert!(matches!(reader.read_to(&mut buffer), Err(Error::TooLarge { size: 101, max: 100 })));
    let (Read::Entry(entry), 7) = reader.read_to(&mut buffer).unwrap() else { panic!("the entry is not complete") };
    assert_eq!((entry.index, &buffer[..7]), (4, &data(3, 7)[..]));
}

#[test]
fn reads_in_place_if_the_entry_is_contiguous() {
    let domain = Domain::new();
    let mut writer = domain.create(5);
    let mut reader = domain.open();
    assert_eq!(reader.read_in_place().unwrap(), Read::Pending);
    assert!(reader.entry_data().is_empty());
    let mut addresses = Vec::new();
    for seed in 0..5 {
        let content = data(seed, 128);
        writer.write(&content, OTHER).unwrap();
        let read = reader.read_in_place().unwrap();
        assert!(matches!(read, Read::Entry(entry) if entry.index == seed * 2), "{read:?}");
        let entry = reader.entry_data();
        assert_eq!((entry.len(), entry.copy_start(&mut [0; 200])), (128, &content[..]));
        addresses.push(entry.as_ptr());
    }
    let slot_address = |slot: usize| addresses[0].wrapping_add(slot % 5 * 64);
    let copies: Vec<_> = (0..5).map(|index| addresses[index] != slot_address(index * 2)).collect();
    // The third entry has the last slot and the first one.
    assert_eq!(copies, [false, false, true, false, false]);

    writer.write(&[], OTHER).unwrap();
    assert!(matches!(reader.read_in_place().unwrap(), Read::Entry(_)) && reader.entry_data().is_empty());
    (0..3).for_each(|seed| writer.write(&data(seed, 128), OTHER).unwrap());
    assert_eq!(reader.read_in_place().unwrap(), Read::Lost);
    assert!(reader.entry_data().is_empty());
}

#[test]
fn peeks_at_an_entry_and_skips_it() {
    let domain = Domain::new();
    let mut writer = domain.create(4);
    let mut reader = domain.open();
    assert_eq!((reader.peek().unwrap(), reader.skip().unwrap()), (Read::Pending, Read::Pending));
    writer.write(&data(1, 100), KEYFRAME).unwrap();
    writer.write(&data(2, 5), KEYFRAME).unwrap();
    let Read::Entry(first) = reader.peek().unwrap() else { panic!("there is no entry") };
    assert_eq!((reader.peek().unwrap(), reader.skip().unwrap()), (Read::Entry(first), Read::Entry(first)));
    let Read::Entry(second) = reader.peek().unwrap() else { panic!("there is no entry") };
    assert_eq!(read_entry(&mut reader), (second, data(2, 5)));

    writer.write(&data(3, 5), KEYFRAME).unwrap();
    assert!(matches!(reader.peek().unwrap(), Read::Entry(_)));
    (4..8).for_each(|seed| writer.write(&data(seed, 5), KEYFRAME).unwrap());
    assert_eq!(reader.peek().unwrap(), Read::Lost);
    assert_eq!(read_entry(&mut reader).1, data(7, 5));
}

#[test]
fn rejects_too_large_entries() {
    let domain = Domain::new();
    let mut writer = domain.create(4);
    let mut reader = domain.open();
    writer.append(&data(1, 100)).unwrap();
    assert!(matches!(writer.append(&[0; 29]), Err(Error::TooLarge { size: 129, max: 128 })));
    writer.commit(OTHER);
    assert_eq!(read_entry(&mut reader).1, data(1, 100));
    assert!(matches!(writer.write(&[0; 129], OTHER), Err(Error::TooLarge { .. })));
    assert_eq!(read_other(&mut reader), Read::Pending);
}

#[test]
fn continues_at_the_newest_keyframe() {
    let domain = Domain::new();
    let mut writer = domain.create(4);
    let mut reader = domain.open();
    for (seed, info) in [(0, KEYFRAME), (1, KEYFRAME), (2, OTHER), (3, KEYFRAME), (4, OTHER)] {
        writer.write(&data(seed, 64), info).unwrap();
    }
    assert_eq!(read_entry(&mut domain.open()).1, data(3, 64));
    assert_eq!(read_other(&mut reader), Read::Lost);
    assert_eq!(read_entry(&mut reader).1, data(3, 64));
    assert_eq!(read_entry(&mut reader).1, data(4, 64));

    for seed in 5..10 {
        writer.write(&data(seed, 64), OTHER).unwrap();
    }
    assert_eq!(read_other(&mut reader), Read::Lost);
    assert_eq!(read_other(&mut reader), Read::Pending);
    writer.write(&data(10, 64), OTHER).unwrap();
    assert_eq!(read_entry(&mut reader).1, data(10, 64));
}

#[test]
fn discarded_entries_overwrite_old_ones() {
    let domain = Domain::new();
    let mut writer = domain.create(4);
    let mut reader = domain.open();
    for seed in 0..4 {
        writer.write(&data(seed, 64), if seed == 2 { KEYFRAME } else { OTHER }).unwrap();
    }
    assert_eq!(read_entry(&mut reader).1, data(0, 64));

    writer.append(&[0; 128]).unwrap();
    writer.discard();
    // Uses only one of the two slots.
    writer.write(&data(4, 64), OTHER).unwrap();
    assert_eq!(read_other(&mut reader), Read::Lost);
    for seed in 2..5 {
        assert_eq!(read_entry(&mut reader).1, data(seed, 64));
    }
    assert_eq!(read_other(&mut reader), Read::Pending);
}

#[test]
fn reads_all_entries_of_a_closed_flow() {
    let domain = Domain::new();
    let mut writer = domain.create(4);
    let mut reader = domain.open();
    writer.write(&data(0, 128), OTHER).unwrap();
    writer.write(&data(1, 1), OTHER).unwrap();
    drop(writer);
    assert!(reader.wait(Duration::ZERO).unwrap());
    assert_eq!(read_entry(&mut reader).1, data(0, 128));
    assert_eq!(read_entry(&mut reader).1, data(1, 1));
    assert_eq!(read_other(&mut reader), Read::Closed);
}

#[test]
fn waits_for_entries_and_the_end() {
    const DELAY: Duration = Duration::from_millis(50);
    const TIMEOUT: Duration = Duration::from_secs(30);
    let domain = Domain::new();
    let mut writer = domain.create(4);
    let mut reader = domain.open();

    let start = Instant::now();
    assert!(!reader.wait(DELAY).unwrap());
    assert!(start.elapsed() >= DELAY);

    let start = Instant::now();
    scope(|scope| {
        scope.spawn(move || {
            sleep(DELAY);
            writer.write(&data(0, 1), OTHER).unwrap();
            sleep(DELAY);
            drop(writer);
        });
        assert!(reader.wait(TIMEOUT).unwrap());
        assert_eq!(read_entry(&mut reader).1, data(0, 1));
        assert!(reader.wait(Duration::MAX).unwrap());
        assert_eq!(read_other(&mut reader), Read::Closed);
    });
    assert!(start.elapsed() < TIMEOUT);
}

#[test]
fn detects_a_deleted_flow_after_a_timeout() {
    let domain = Domain::new();
    let _writer = domain.create(4);
    let mut reader = domain.open();
    fs::remove_dir_all(domain.0.join(format!("{ID}.ix-packet-flow"))).unwrap();
    assert_eq!(read_other(&mut reader), Read::Pending);
    assert!(reader.wait(Duration::from_millis(1)).unwrap());
    assert_eq!(read_other(&mut reader), Read::Closed);
}

/// Returns the number of entries and of losses.
fn read_until_closed(mut reader: Reader, pause: impl Fn()) -> (u64, u64) {
    let (mut entries, mut losses, mut last) = (0, 0, None);
    let mut buffer = Vec::new();
    loop {
        match reader.read(&mut buffer).unwrap() {
            Read::Entry(entry) => {
                assert!(last < Some(entry.index));
                last = Some(entry.index);
                assert_eq!(buffer, data(entry.info.presentation_time as u64, entry.info.decoding_time as usize));
                entries += 1;
                pause();
            }
            Read::Pending => assert!(reader.wait(Duration::from_secs(30)).unwrap()),
            Read::Lost => losses += 1,
            Read::Closed => return (entries, losses),
        }
    }
}

#[test]
fn never_returns_overwritten_data() {
    const COUNT: u64 = 200_000;
    let domain = Domain::new();
    let mut writer = domain.create(8);
    let (fast, slow) = (domain.open(), domain.open());
    scope(|scope| {
        let fast = scope.spawn(|| read_until_closed(fast, || {}));
        let slow = scope.spawn(|| read_until_closed(slow, || sleep(Duration::from_micros(20))));
        for seed in 0..COUNT {
            let size = (seed * 37 % 257) as usize;
            let info = EntryInfo {
                presentation_time: seed as i64,
                decoding_time: size as i64,
                keyframe: seed % 5 == 0,
                ..OTHER
            };
            writer.write(&data(seed, size), info).unwrap();
        }
        drop(writer);
        let (fast, slow) = (fast.join().unwrap(), slow.join().unwrap());
        println!("fast: {fast:?}, slow: {slow:?}");
        assert!(fast.0 > 0 && slow.0 > 0 && slow.1 > 0);
    });
}
