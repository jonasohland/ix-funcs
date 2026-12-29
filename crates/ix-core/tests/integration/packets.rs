use std::time::Duration;

use ix_core::{
    Event, Loop, Result, Setup, Tick, Validity,
    packets::CodedVideo,
    processor::{Info, Processor},
    video::{Accepts, Location},
};
use ix_packet_flow::{EntryInfo, Read, Reader, Writer};
use ix_testing::{Domain, read, write};
use serde_json::Value;

use crate::common::*;

const MAX_SIZE: usize = 100;
const PERIOD: u64 = 20_000_000;

/// Writes the first byte of the input several times, and sets the last byte in `finish`.
struct Repeat(*mut u8);

unsafe impl Send for Repeat {}

impl Processor<u8, ()> for Repeat {
    fn process(&mut self, info: Info<u8, ()>) -> Result<()> {
        let value = unsafe { *info.inputs[0].video().planes[0] };
        let output = info.outputs[0].data_mut();
        assert_eq!(output.capacity, MAX_SIZE);
        output.size = usize::from(value) + 1;
        unsafe { output.data.write_bytes(value, output.size) };
        self.0 = unsafe { output.data.add(output.size - 1) };
        Ok(())
    }

    fn finish(&mut self) -> Result<Validity> {
        unsafe { *self.0 = 0xff };
        Ok(Validity::Valid)
    }
}

fn declare(setup: &mut Setup<u8>) {
    let video = CodedVideo { format: format(), media_type: "video/test", max_size: MAX_SIZE };
    let input = setup.video_input("input", Location::Host, Accepts::Only(format())).unwrap();
    let output = setup.packet_output("output", Location::Host, &video).unwrap();
    let prepare = |_: Tick, _: &_, _: &_, _: &_| ();
    let (inputs, outputs) = (vec![input], vec![output]);
    let process = Repeat(std::ptr::null_mut());
    setup.follow(input, Loop { inputs, outputs, tables: vec![], assets: vec![], prepare, process }).unwrap();
}

fn expect_frame(reader: &mut Reader, index: u64, value: u8, discontinuity: bool) {
    let mut data = Vec::new();
    assert!(reader.wait(Duration::from_secs(2)).unwrap());
    let Read::Entry(entry) = reader.read(&mut data).unwrap() else { panic!("there is no entry for {index}") };
    let time = (index * PERIOD) as i64;
    assert_eq!((entry.info.presentation_time, entry.info.decoding_time), (time, time));
    assert!(entry.info.keyframe && entry.info.end_of_frame);
    assert_eq!(entry.info.discontinuity, discontinuity, "{index}");
    let mut expected = vec![value; usize::from(value)];
    expected.push(0xff);
    assert_eq!(data, expected);
}

#[test]
fn writes_each_frame_to_a_packet_flow() {
    let domain = Domain::new();
    let mut writer = domain.create_flow(INPUT);
    let mut setup = setup(&domain);
    declare(&mut setup);
    let mut reader = Reader::open(domain.path(), OUTPUT).unwrap();
    let definition: Value = serde_json::from_str(reader.definition()).unwrap();
    assert_eq!(definition["media_type"], "video/test");
    assert_eq!(definition["bit_rate"], MAX_SIZE * 8 * 50 / 1000);
    assert_eq!(definition["frame_width"], format().width);

    write(&mut writer, 1000, 10);
    let function = Function::new(setup);
    function.connect();
    expect_frame(&mut reader, 1000, 10, false);
    write(&mut writer, 1001, 99);
    expect_frame(&mut reader, 1001, 99, false);
    // The grain 1002 is lost.
    write(&mut writer, 1003, 0);
    expect_frame(&mut reader, 1003, 0, true);
    write(&mut writer, 1004, 1);
    expect_frame(&mut reader, 1004, 1, false);

    let stats = function.stop();
    assert_eq!((stats.grains, stats.lost), (4, 1));
    assert!(matches!(reader.read(&mut Vec::new()).unwrap(), Read::Closed));
}

/// Fills the output with the first byte of the input. A frame that begins with 0 is damaged.
struct Fill(Validity);

impl Processor<u8, ()> for Fill {
    fn process(&mut self, info: Info<u8, ()>) -> Result<()> {
        let (input, output) = (info.inputs[0].data(), info.outputs[0].video());
        assert_eq!(input.capacity, MAX_SIZE);
        let data = unsafe { std::slice::from_raw_parts(input.data, input.size) };
        assert!(data.iter().all(|byte| *byte == data[0]));
        assert_eq!(data.len(), usize::from(data[0]) + 1);
        unsafe { output.planes[0].write_bytes(data[0], output.layout.size()) };
        self.0 = if data[0] == 0 { Validity::Invalid } else { Validity::Valid };
        Ok(())
    }

    fn finish(&mut self) -> Result<Validity> {
        Ok(self.0)
    }
}

fn create_packets(domain: &Domain) -> Writer {
    let video = CodedVideo { format: format(), media_type: "video/test", max_size: MAX_SIZE };
    let definition = video.to_definition(INPUT, "test", "packets").to_string();
    Writer::create(domain.path(), INPUT, &definition, video.ring().unwrap()).unwrap()
}

fn write_packet(writer: &mut Writer, index: u64, value: u8) {
    let info = EntryInfo { presentation_time: (index * PERIOD) as i64, keyframe: true, ..EntryInfo::default() };
    writer.write(&vec![value; usize::from(value) + 1], info).unwrap();
}

#[test]
fn reads_each_frame_from_a_packet_flow() {
    let domain = Domain::new();
    let mut writer = create_packets(&domain);
    let mut setup = setup(&domain);
    let video = CodedVideo { format: format(), media_type: "video/test", max_size: MAX_SIZE };
    let input = setup.packet_input("input", Location::Host, &video).unwrap();
    let output = setup.video_output("output", Location::Host, &format()).unwrap();
    let prepare = |_: Tick, _: &_, _: &_, _: &_| ();
    let (inputs, outputs) = (vec![input], vec![output]);
    let process = Fill(Validity::Valid);
    setup.follow(input, Loop { inputs, outputs, tables: vec![], assets: vec![], prepare, process }).unwrap();
    let function = Function::new(setup);
    function.connect();
    let mut output = domain.open_flow(OUTPUT);

    write_packet(&mut writer, 1000, 1);
    assert_eq!(read(&mut output, 1000), Some(1));
    // Several frames without a pause.
    (1001..1006).for_each(|index| write_packet(&mut writer, index, (index - 990) as u8));
    (1001..1006).for_each(|index| assert_eq!(read(&mut output, index), Some((index - 990) as u8), "{index}"));
    // The frames 1006 and 1007 are lost.
    write_packet(&mut writer, 1008, 5);
    assert_eq!([1006, 1007, 1008].map(|index| read(&mut output, index)), [None, None, Some(5)]);
    // A damaged frame.
    write_packet(&mut writer, 1009, 0);
    write_packet(&mut writer, 1010, 6);
    assert_eq!([1009, 1010].map(|index| read(&mut output, index)), [None, Some(6)]);
    // A frame that is larger than the maximum. The slots have 128 bytes.
    write_packet(&mut writer, 1011, 110);
    write_packet(&mut writer, 1012, 7);
    assert_eq!([1011, 1012].map(|index| read(&mut output, index)), [None, Some(7)]);

    write_packet(&mut writer, 1013, 8);
    drop(writer);
    assert_eq!(function.event(), Event::Closed { input: "input".into(), flow_id: INPUT.into() });
    assert_eq!(read(&mut output, 1013), Some(8));
    let mut writer = create_packets(&domain);
    function.running.old_flows().iter().for_each(|flows| flows.release());
    function.connect();
    write_packet(&mut writer, 1014, 9);
    assert_eq!(read(&mut output, 1014), Some(9));

    let stats = function.stop();
    assert_eq!((stats.grains, stats.rejected, stats.lost), (12, 1, 3));
}

#[test]
fn a_timeline_loop_has_no_packet_input() {
    let domain = Domain::new();
    let mut setup = setup(&domain);
    let video = CodedVideo { format: format(), media_type: "video/test", max_size: MAX_SIZE };
    let input = setup.packet_input("input", Location::Host, &video).unwrap();
    let output = setup.video_output("output", Location::Host, &format()).unwrap();
    let prepare = |_: Tick, _: &_, _: &_, _: &_, _: &mut _| ();
    let (inputs, outputs) = (vec![input], vec![output]);
    let process = Fill(Validity::Valid);
    let declaration = Loop { inputs, outputs, tables: vec![], assets: vec![], prepare, process };
    let error = setup.timeline(format().rate, 0, declaration).unwrap_err();
    assert_eq!(error.to_string(), "the input has no video");
}
