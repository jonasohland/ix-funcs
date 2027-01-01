use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use ix_packet_flow::{Config, EntryInfo, Read, Reader, Writer};
use ix_testing::{Domain, codestream};

use super::*;
use crate::{
    Clock, FrameRate, HEADER_SIZE, Head, Header, Now, PathStats, Receiver, ReceiverConfig, Sender, TimeSource,
};

const FLOW: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1b01";
const RATE: FrameRate = FrameRate { numerator: 60_000, denominator: 1001 };
const CLOCK: Clock = Clock { rate: CLOCK_RATE };
const COLOR: Color = Color { primaries: 9, transfer: 18, matrix: 9, is_full_range: false };
const VIDEO: VideoInformation = VideoInformation { frame_rate: RATE, bit_rate: 373, color: COLOR };
const PAYLOAD_TYPE: u8 = 98;
const LIMIT: Duration = Duration::from_millis(10);
/// In 2026.
const TIME: i64 = 1_798_600_000_000_000_000;
/// 512 bytes of data, with 60 bytes of boxes in the first packet.
const PACKET_SIZE: usize = 530;
const SIZE: usize = 2000;

type Packet = Vec<u8>;

fn content(seed: u64) -> Vec<u8> {
    codestream(64, 32, SIZE, seed)
}

fn frame_time(index: i64) -> i64 {
    RATE.nearest_start(TIME + index * RATE.period() + index / 3)
}

fn sender(ssrc: u32, sequence: u16) -> Sender {
    let packetizer = JpegXsPacketizer::new(VIDEO, PACKET_SIZE).unwrap();
    Sender::new(PAYLOAD_TYPE, ssrc, sequence, CLOCK, Box::new(packetizer))
}

fn packets(sender: &mut Sender, entry: &[u8], time: i64) -> Vec<Packet> {
    let info = EntryInfo { presentation_time: time, end_of_frame: true, ..EntryInfo::default() };
    let count = sender.start(entry.into(), &info).unwrap();
    let mut head = Head::EMPTY;
    let packet = |index| {
        let range = sender.packet(index, &mut head);
        [head.bytes(), &entry[range]].concat()
    };
    (0..count).map(packet).collect()
}

/// The packets of the frames with these numbers. There are 5 for each frame.
fn stream(ssrc: u32, sequence: u16, frames: std::ops::Range<i64>) -> Vec<Packet> {
    let mut sender = sender(ssrc, sequence);
    frames.flat_map(|index| packets(&mut sender, &content(index as u64), frame_time(index))).collect()
}

/// Counts the packets that the receiver has not dropped.
struct CountedPacket {
    packet: Packet,
    _counter: Arc<()>,
}

impl AsRef<[u8]> for CountedPacket {
    fn as_ref(&self) -> &[u8] {
        &self.packet
    }
}

struct Test {
    _domain: Domain,
    writer: Writer,
    reader: Reader,
    receiver: Receiver<CountedPacket>,
    now: Now,
    counter: Arc<()>,
}

impl Test {
    fn new(time_source: TimeSource) -> Self {
        let domain = Domain::new();
        let writer = Writer::create(domain.path(), FLOW, "", Config { slot_count: 64, slot_size: 1024 }).unwrap();
        let reader = Reader::open(domain.path(), FLOW).unwrap();
        let config = ReceiverConfig { payload_type: PAYLOAD_TYPE, reorder_limit: LIMIT, time_source };
        let receiver = Receiver::new(config, CLOCK, RATE, 64, Box::new(JpegXsDepacketizer::new(64, 32)));
        let now = Now { monotonic: Instant::now(), tai: TIME + 1_000_000 };
        Self { _domain: domain, writer, reader, receiver, now, counter: Arc::default() }
    }

    fn wait(&mut self, time: Duration) {
        self.now.monotonic += time;
        self.now.tai += time.as_nanos() as i64;
        self.receiver.poll(self.now.monotonic, &mut self.writer);
    }

    fn held_count(&self) -> usize {
        Arc::strong_count(&self.counter) - 1
    }

    fn receive_on(&mut self, path: usize, packet: &Packet) {
        let packet = CountedPacket { packet: packet.clone(), _counter: self.counter.clone() };
        self.receiver.receive(path, packet, self.now, &mut self.writer);
    }

    fn receive<'a>(&mut self, packets: impl IntoIterator<Item = &'a Packet>) {
        packets.into_iter().for_each(|packet| self.receive_on(0, packet));
    }

    /// Returns the numbers of the new frames, and whether they have the flag `discontinuity`.
    fn frames(&mut self) -> Vec<(i64, bool)> {
        let mut frames = Vec::new();
        let mut data = Vec::new();
        while let Read::Entry(entry) = self.reader.read(&mut data).unwrap() {
            let time = entry.info.presentation_time;
            let index = (time - TIME + RATE.period() / 2) / RATE.period();
            assert_eq!(time, frame_time(index));
            assert_eq!(data, content(index as u64), "{index}");
            assert!(entry.info.keyframe && entry.info.end_of_frame);
            frames.push((index, entry.info.discontinuity));
        }
        frames
    }
}

#[test]
fn creates_the_packets_of_a_frame() {
    let entry = content(1);
    let packets = packets(&mut sender(7, 65_534), &entry, TIME);
    assert_eq!(packets.iter().map(Vec::len).collect::<Vec<_>>(), [528, 528, 528, 528, 28]);
    for (index, packet) in packets.iter().enumerate() {
        let is_last = index == 4;
        let expected = Header {
            marker: is_last,
            payload_type: PAYLOAD_TYPE,
            sequence: 65_534_u16.wrapping_add(index as u16),
            timestamp: CLOCK.timestamp(TIME),
            ssrc: 7,
        };
        assert_eq!(Header::parse(packet), Some((expected, HEADER_SIZE..packet.len())));
        // T is set, K and I are not, and the frame counter is 1.
        assert_eq!(packet[12..16], [if is_last { 0xa0 } else { 0x80 }, 0x40, 0, index as u8]);
    }
    #[rustfmt::skip]
    let boxes = [
        0, 0, 0, 42, b'j', b'p', b'v', b's',
        0, 0, 0, 22, b'j', b'p', b'v', b'i', 0, 0, 1, 0x75, 2, 0, 0, 60, 0x80, 0x90, 0, 0, 0, 0,
        0, 0, 0, 12, b'j', b'x', b'p', b'l', 0x4a, 0x40, 0x10, 0x04,
        0, 0, 0, 18, b'c', b'o', b'l', b'r', 5, 0, 0, 0, 9, 0, 18, 0, 9, 0,
    ];
    assert_eq!(packets[0][16..76], boxes);
    let data: Vec<u8> = packets.iter().flat_map(|packet| &packet[16..]).copied().collect();
    assert_eq!(data[60..], entry);
}

#[test]
fn a_payload_header_has_all_fields() {
    let header = PayloadHeader {
        is_sequential: false,
        is_slice_mode: true,
        is_last: false,
        interlaced: 2,
        frame: 31,
        packet: 2049,
    };
    assert_eq!(header.to_bytes(), [0b0101_0111, 0b1100_0000, 0b0000_1000, 1]);
    assert_eq!(PayloadHeader::parse(&header.to_bytes()), Some((header, &[][..])));
    assert_eq!(PayloadHeader::parse(&[0; 3]), None);
}

#[test]
fn rejects_formats_without_a_frame_rate_code() {
    let create = |numerator, denominator| {
        let video = VideoInformation { frame_rate: FrameRate { numerator, denominator }, ..VIDEO };
        JpegXsPacketizer::new(video, PACKET_SIZE).is_ok()
    };
    assert!(create(50, 1) && create(100, 2) && create(24_000, 1001));
    assert!(!create(25, 2) && !create(50, 0));
    assert!(JpegXsPacketizer::new(VIDEO, MIN_PACKET_SIZE - 1).is_err());
}

#[test]
fn restores_frames() {
    let mut test = Test::new(TimeSource::Timestamp);
    // The sequence numbers and the frame counters start again at 0.
    for packets in stream(1, 65_500, 0..40).chunks(5) {
        test.receive(packets);
        assert_eq!(test.frames().len(), 1);
    }
    assert_eq!(test.receiver.stats().paths[0], PathStats { received: 200, missing: 0 });
    assert_eq!((test.held_count(), test.receiver.stats().lost), (0, 0));
}

#[test]
fn drops_incomplete_frames() {
    let mut test = Test::new(TimeSource::Timestamp);
    let packets = stream(1, 0, 0..12);
    // The first packet of 2, the last one of 4, all of 6, and one from the end of 8 to the start of 9.
    let lost = |index: usize| matches!(index, 10 | 24 | 30..35 | 44 | 45);
    test.receive(packets.iter().enumerate().filter(|(index, _)| !lost(*index)).map(|(_, packet)| packet));
    test.wait(LIMIT);
    let expected = [(0, false), (1, false), (3, true), (5, true), (7, true), (10, true), (11, false)];
    assert_eq!(test.frames(), expected);
    assert_eq!((test.receiver.stats().lost, test.receiver.stats().damaged), (9, 0));
    assert_eq!(test.held_count(), 0);
}

#[test]
fn starts_in_the_middle_of_a_frame() {
    let mut test = Test::new(TimeSource::Timestamp);
    test.receive(&stream(1, 0, 0..3)[2..]);
    assert_eq!(test.frames(), [(1, false), (2, false)]);
}

#[test]
fn merges_two_paths() {
    let mut test = Test::new(TimeSource::Timestamp);
    let packets = stream(1, 65_530, 0..10);
    // The second path has a delay of 7 packets. Each one loses other packets.
    for index in 0..packets.len() + 7 {
        if let Some(packet) = packets.get(index).filter(|_| index % 5 != 2) {
            test.receive_on(0, packet);
        }
        if let Some(packet) = index.checked_sub(7).map(|index| &packets[index]).filter(|_| index % 7 != 0) {
            test.receive_on(1, packet);
        }
    }
    test.wait(LIMIT);
    // The packets 7 and 42 are lost on both paths.
    let expected = [(0, false), (2, true), (3, false), (4, false), (5, false), (6, false), (7, false), (9, true)];
    assert_eq!(test.frames(), expected);
    assert_eq!(test.receiver.stats().lost, 2);
}

#[test]
fn continues_on_one_path() {
    let mut test = Test::new(TimeSource::Timestamp);
    let packets = stream(1, 0, 0..6);
    for (index, packet) in packets.iter().enumerate() {
        if !(12..20).contains(&index) {
            test.receive_on(0, packet);
        }
        if index < 22 {
            test.receive_on(1, packet);
        }
    }
    assert_eq!(test.frames(), (0..6).map(|index| (index, false)).collect::<Vec<_>>());
    let stats = test.receiver.stats();
    assert_eq!(stats.paths, [PathStats { received: 22, missing: 8 }, PathStats { received: 22, missing: 0 }]);
    assert_eq!((stats.lost, stats.ignored), (0, 0));
}

#[test]
fn ignores_a_second_stream_until_the_first_one_ends() {
    let mut test = Test::new(TimeSource::Timestamp);
    let (first, second) = (stream(1, 0, 0..4), stream(2, 30_000, 4..12));
    for (first, second) in first.iter().zip(&second) {
        test.receive([first, second]);
    }
    assert_eq!(test.receiver.stats().ignored, 20);
    test.wait(Duration::from_millis(50));
    test.receive(&second[20..]);
    let expected = [(0, false), (1, false), (2, false), (3, false), (8, true), (9, false), (10, false), (11, false)];
    assert_eq!(test.frames(), expected);

    // The same source with other sequence numbers.
    let third = stream(2, 5000, 12..16);
    test.receive(&third[..5]);
    test.wait(Duration::from_millis(50));
    test.receive(&third[5..]);
    assert_eq!(test.frames(), [(13, true), (14, false), (15, false)]);
}

#[test]
fn uses_the_arrival_time() {
    let mut test = Test::new(TimeSource::Arrival);
    let start = test.now.tai;
    // The times of the sender start at 0.
    let mut sender = sender(1, 0);
    let mut times = Vec::new();
    let mut data = Vec::new();
    for index in 0..4 {
        let packets = packets(&mut sender, &content(0), index * RATE.period());
        test.receive(&packets);
        // The arrival has a variation of 2 ms, and the last frame has a delay of 20 ms.
        test.wait(Duration::from_nanos(RATE.period() as u64) + Duration::from_millis([2, 0, 18, 0][index as usize]));
        let Read::Entry(entry) = test.reader.read(&mut data).unwrap() else { panic!("there is no frame") };
        times.push(entry.info.presentation_time - start);
    }
    for (index, time) in times[..3].iter().enumerate() {
        assert!((time - index as i64 * RATE.period()).abs() < 12_000, "{times:?}");
    }
    assert_eq!(times[3], 3 * RATE.period() + 20_000_000);
}

#[test]
fn keeps_times_that_are_not_the_start_of_a_frame() {
    let mut test = Test::new(TimeSource::Timestamp);
    let time = frame_time(0) + 3_000_000;
    test.receive(&packets(&mut sender(1, 0), &content(0), time));
    let Read::Entry(entry) = test.reader.read(&mut Vec::new()).unwrap() else { panic!("there is no frame") };
    assert!((0..11_112).contains(&(time - entry.info.presentation_time)));
}

#[test]
fn rejects_damaged_frames() {
    type Change = fn(&mut Vec<Packet>);
    let changes: [(&str, Change); 9] = [
        ("no payload header", |packets| packets[1].truncate(15)),
        ("slice packetization mode", |packets| packets[0][12] |= 0x40),
        ("interlaced", |packets| packets[0][12] |= 0x10),
        ("no complete boxes", |packets| packets[0].truncate(70)),
        ("no complete boxes", |packets| packets[0][19] = 7),
        ("does not start with SOC", |packets| packets[0][76] = 0),
        ("no picture header", |packets| packets[0].truncate(90)),
        ("64x33 instead of 64x32", |packets| packets[0][97] = 33),
        ("1995 bytes instead of 2000", |packets| packets[4].truncate(23)),
    ];
    for (error, change) in changes {
        let mut test = Test::new(TimeSource::Timestamp);
        let mut sender = sender(1, 0);
        let mut frames: Vec<_> =
            (0..3).map(|index| packets(&mut sender, &content(index as u64), frame_time(index))).collect();
        change(&mut frames[1]);
        frames.iter().for_each(|packets| test.receive(packets));
        assert_eq!(test.frames(), [(0, false), (2, true)], "{error}");
        let actual = test.receiver.take_error().unwrap();
        assert!(actual.contains(error), "{actual} instead of {error}");
        assert!(test.receiver.stats().damaged > 0);
    }
}

#[test]
fn ignores_padding_after_the_codestream() {
    let mut test = Test::new(TimeSource::Timestamp);
    let mut packets = packets(&mut sender(1, 0), &content(0), frame_time(0));
    packets[4].extend([0; 100]);
    test.receive(&packets);
    assert_eq!(test.frames(), [(0, false)]);
}

#[test]
fn ignores_other_packets() {
    let mut test = Test::new(TimeSource::Timestamp);
    let mut packet = stream(1, 0, 0..1).remove(0);
    packet[1] = 97;
    test.receive([&packet, &vec![0; 5], &vec![]]);
    assert_eq!((test.receiver.stats().ignored, test.held_count()), (3, 0));
}

#[test]
fn accepts_a_restarted_sender_with_lower_sequence_numbers() {
    // The pause between the streams, and the first frame that is received.
    for (pause_ms, first) in [(1000, 4), (0, 7)] {
        let mut test = Test::new(TimeSource::Timestamp);
        test.receive(&stream(1, 1000, 0..4));
        test.wait(Duration::from_millis(pause_ms));
        for packets in stream(1, 960, 4..12).chunks(5) {
            test.receive(packets);
            test.wait(Duration::from_millis(17));
        }
        let frames = test.frames();
        let expected: Vec<_> = (0..4).chain(first..12).map(|index| (index, index == first)).collect();
        assert_eq!(frames, expected, "{pause_ms}");
        assert_eq!(test.receiver.stats().ignored, 5 * (first as u64 - 4));
    }
}

#[test]
fn accepts_a_restarted_sender_with_lower_timestamps() {
    let mut test = Test::new(TimeSource::Timestamp);
    test.receive(&stream(1, 1000, 100..104));
    for packets in stream(1, 960, 0..12).chunks(5) {
        test.receive(packets);
        test.wait(Duration::from_millis(17));
    }
    let frames = test.frames();
    assert_eq!(frames[..4], [100, 101, 102, 103].map(|index| (index, false)));
    assert_eq!(frames[4..], [(6, true), (7, false), (8, false), (9, false), (10, false), (11, false)]);
}

#[test]
fn does_not_repeat_frames_after_an_interruption_of_both_paths() {
    let mut test = Test::new(TimeSource::Timestamp);
    let packets = stream(1, 0, 0..8);
    packets[..20].iter().for_each(|packet| test.receive_on(0, packet));
    packets[..10].iter().for_each(|packet| test.receive_on(1, packet));
    test.wait(Duration::from_millis(500));
    packets[10..].iter().for_each(|packet| test.receive_on(1, packet));
    assert_eq!(test.frames(), (0..8).map(|index| (index, false)).collect::<Vec<_>>());
}

#[test]
fn counts_missing_packets_after_a_long_outage_of_a_path() {
    let mut test = Test::new(TimeSource::Timestamp);
    // Only the headers are relevant.
    let packet = |index: u32| {
        let header =
            Header { marker: false, payload_type: PAYLOAD_TYPE, sequence: index as u16, timestamp: index, ssrc: 1 };
        [&header.to_bytes()[..], &[0x80, 0, 0, 1]].concat()
    };
    for index in 0..150_000 {
        test.receive_on(0, &packet(index));
        if !(100..140_100).contains(&index) && index % 2 == 0 {
            test.receive_on(1, &packet(index));
        }
    }
    let received = 50 + 9900 / 2;
    let paths = [PathStats { received: 150_000, missing: 0 }, PathStats { received, missing: 149_999 - received }];
    assert_eq!(test.receiver.stats().paths, paths);
}

#[test]
fn gives_up_missing_packets_if_the_window_is_full() {
    let mut test = Test::new(TimeSource::Timestamp);
    // The window has 64 packets, and nothing is received later than the time limit.
    let packets = stream(1, 0, 0..20);
    test.receive(packets.iter().enumerate().filter(|(index, _)| *index != 7).map(|(_, packet)| packet));
    let expected: Vec<_> = (0..20).filter(|index| *index != 1).map(|index| (index, index == 2)).collect();
    assert_eq!(test.frames(), expected);
    assert_eq!((test.receiver.stats().lost, test.receiver.stats().ignored), (1, 0));
}
