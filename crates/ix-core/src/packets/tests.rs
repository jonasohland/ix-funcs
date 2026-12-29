use ix_packet_flow::{Read, Reader};
use ix_testing::{Domain, definition};

use super::*;
use crate::video::from_definition;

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
