use std::time::Duration;

use ix_core::{
    Loop, Result, Setup, Tick,
    packets::CodedVideo,
    processor::{Info, Processor},
    video::{Accepts, Location},
};
use ix_packet_flow::{Read, Reader};
use ix_testing::{Domain, write};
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

    fn finish(&mut self) -> Result<()> {
        unsafe { *self.0 = 0xff };
        Ok(())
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
