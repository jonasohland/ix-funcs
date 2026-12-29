use ix_packet_flow::{Read, Reader};
use ix_testing::{Domain, definition};

use super::*;
use crate::{
    Availability,
    mxl::Instance,
    source::{NEVER, Source},
    video::{from_definition, same},
};

const FLOW: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1b01";

fn create(domain: &Domain) -> (PacketOutput, Reader) {
    let format = from_definition(&definition(FLOW, 50)).unwrap();
    let video = CodedVideo { format, media_type: "video/test", max_size: 100 };
    let output = PacketOutput::new(domain.path(), "test", "output", FLOW, &video, None).unwrap();
    (output, Reader::open(domain.path(), FLOW).unwrap())
}

fn tick(index: u64) -> Tick {
    Tick { index, time: index * 20_000_000 }
}

fn discontinuity(output: &mut PacketOutput, reader: &mut Reader, index: u64) -> bool {
    output.commit(tick(index), 1).unwrap();
    match reader.read(&mut Vec::new()).unwrap() {
        Read::Entry(entry) => entry.info.discontinuity,
        _ => panic!("there is no entry for {index}"),
    }
}

#[test]
fn marks_the_first_frame_after_a_skipped_one() {
    let domain = Domain::new();
    let (mut output, mut reader) = create(&domain);
    output.skip(10);
    assert!(discontinuity(&mut output, &mut reader, 11));
    assert!(!discontinuity(&mut output, &mut reader, 12));
    output.skip(13);
    assert!(discontinuity(&mut output, &mut reader, 14));
}

#[test]
fn marks_a_frame_after_a_gap_without_a_skip() {
    let domain = Domain::new();
    let (mut output, mut reader) = create(&domain);
    assert!(!discontinuity(&mut output, &mut reader, 10));
    assert!(discontinuity(&mut output, &mut reader, 12));
}

#[test]
fn rejects_a_frame_without_a_size() {
    let domain = Domain::new();
    let (mut output, mut reader) = create(&domain);
    let error = output.commit(tick(10), 0).unwrap_err();
    assert_eq!(error.to_string(), "the processor has not set the size of the output output");
    assert!(matches!(reader.read(&mut Vec::new()).unwrap(), Read::Pending));
}

#[test]
fn a_definition_has_the_format_and_the_bit_rate() {
    let format = from_definition(&definition(FLOW, 50)).unwrap();
    let video = CodedVideo { format, media_type: "video/test", max_size: 100 };
    let read = CodedVideoInfo::from_definition(&video.to_definition(FLOW, "test", "output").to_string()).unwrap();
    assert!(same(&read.format, &format));
    assert_eq!((&*read.media_type, read.bit_rate), ("video/test", 40));
    assert_eq!(video.ring().unwrap(), Config { slot_count: SLOT_COUNT, slot_size: 128 });
    let error = CodedVideoInfo::from_definition(&definition(FLOW, 50).to_string()).unwrap_err();
    assert_eq!(error.to_string(), "the flow definition has no valid bit_rate");
}

const PERIOD: i64 = 20_000_000;

fn open_source(domain: &Domain) -> (Writer, PacketSource) {
    let format = from_definition(&definition(FLOW, 50)).unwrap();
    let video = CodedVideo { format, media_type: "video/test", max_size: 100 };
    let definition = video.to_definition(FLOW, "test", "output").to_string();
    let writer = Writer::create(domain.path(), FLOW, &definition, video.ring().unwrap()).unwrap();
    let source = PacketSource::open(Instance::open(domain.path()).unwrap(), FLOW, &video).unwrap();
    (writer, source)
}

fn write_at(writer: &mut Writer, presentation_time: i64, data: &[u8]) {
    let info = EntryInfo { presentation_time, keyframe: true, end_of_frame: true, ..EntryInfo::default() };
    writer.write(data, info).unwrap();
}

fn read_index(source: &mut PacketSource) -> u64 {
    let index = source.newest().unwrap().unwrap();
    assert_eq!(source.check(index).unwrap(), Availability::Ready);
    assert_eq!(source.read(&mut [0; 100]).unwrap(), Some(1));
    index
}

#[test]
fn frames_between_two_grains_have_consecutive_indexes() {
    let domain = Domain::new();
    let (mut writer, mut source) = open_source(&domain);
    // The differences between the times are not exact, as with RTP timestamps.
    for (position, jitter) in (0..).zip([-9000, 9000, -9000, 9000, 9000, -9000]) {
        write_at(&mut writer, (1000 + position) * PERIOD + PERIOD / 2 + jitter, &[1]);
        assert_eq!(read_index(&mut source), 1000 + position as u64);
    }
    write_at(&mut writer, 1008 * PERIOD, &[1]);
    assert_eq!(read_index(&mut source), 1008);
    write_at(&mut writer, 1010 * PERIOD, &[1]);
    assert_eq!(read_index(&mut source), 1010);
}

#[test]
fn a_packet_source_skips_frames_before_the_index() {
    let domain = Domain::new();
    let (mut writer, mut source) = open_source(&domain);
    assert_eq!((source.newest().unwrap(), source.check(NEVER).unwrap()), (None, Availability::Pending));
    write_at(&mut writer, 10 * PERIOD, &[1]);
    // The frame was committed after the call of `newest`.
    assert_eq!(source.check(NEVER).unwrap(), Availability::Pending);
    assert_eq!(source.newest().unwrap(), Some(10));
    assert_eq!(source.check(9).unwrap(), Availability::Lost);
    write_at(&mut writer, -5, &[1]);
    assert_eq!(source.check(11).unwrap(), Availability::Pending);
    assert_eq!((source.take_dropped(), source.take_dropped()), (2, 0));
    write_at(&mut writer, 11 * PERIOD, &[2; 3]);
    drop(writer);
    assert_eq!(source.check(11).unwrap(), Availability::Ready);
    let mut data = [0; 100];
    assert_eq!((source.read(&mut data).unwrap(), &data[..4]), (Some(3), &[2, 2, 2, 0][..]));
    assert_eq!(source.check(12).unwrap(), Availability::Closed);
    assert_eq!(source.check(NEVER).unwrap(), Availability::Closed);
}

#[test]
fn a_wrong_time_in_the_future_does_not_stop_the_source() {
    let domain = Domain::new();
    let (mut writer, mut source) = open_source(&domain);
    let now = Instance::open(domain.path()).unwrap().time() as i64 / PERIOD;
    write_at(&mut writer, now * PERIOD, &[1]);
    assert_eq!(read_index(&mut source), now as u64);
    write_at(&mut writer, (now + 3600 * 50) * PERIOD, &[1]);
    assert_eq!(source.check(now as u64 + 1).unwrap(), Availability::Pending);
    write_at(&mut writer, (now + 2) * PERIOD, &[1]);
    assert_eq!(source.check(now as u64 + 1).unwrap(), Availability::Lost);
    assert_eq!((read_index(&mut source), source.take_dropped()), (now as u64 + 2, 1));
}

#[test]
fn a_packet_source_finds_a_deleted_flow() {
    let domain = Domain::new();
    let (writer, mut source) = open_source(&domain);
    std::fs::remove_dir_all(domain.path().join(format!("{FLOW}.ix-packet-flow"))).unwrap();
    assert_eq!(source.check(1).unwrap(), Availability::Closed);
    drop(writer);
}

#[test]
fn an_input_rejects_other_flows() {
    let domain = Domain::new();
    let (_writer, _) = open_source(&domain);
    let format = from_definition(&definition(FLOW, 50)).unwrap();
    let video = CodedVideo { format, media_type: "video/test", max_size: 100 };
    let error = |video: CodedVideo| {
        let result = PacketSource::open(Instance::open(domain.path()).unwrap(), FLOW, &video);
        let Err(Error::Format(message)) = result else { panic!("the flow is accepted") };
        message
    };
    assert_eq!(
        error(CodedVideo { max_size: 97, ..video }),
        "a bit rate of 40 kbit/s is not accepted, the maximum is 39"
    );
    assert_eq!(
        error(CodedVideo { media_type: "video/other", ..video }),
        "video/test is not accepted, only video/other"
    );
    let format = VideoFormat { width: 48, ..format };
    assert!(error(CodedVideo { format, ..video }).starts_with("96x48 at 50/1"));
}
