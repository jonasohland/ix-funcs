use std::time::{Duration, Instant};

use ix_control::v1::{Connection, Instance, OutputFlow, Result as Applied, result::Outcome};
use ix_core::Validity;
use ix_function_testing::{FunctionTest, scheduled_params, to_any};
use ix_packet_flow::{Config as RingConfig, Entry, Read, Reader, Writer};
use ix_proto::{
    ToNative,
    v1::{Pixel, Rational, VideoFormat},
};
use ix_rtp::{
    Clock, FrameRate, Head, Now, Receiver, ReceiverConfig, Sender, TimeSource,
    jpeg_xs::{CLOCK_RATE, Color, JpegXsDepacketizer, JpegXsPacketizer, PictureHeader, VideoInformation},
};
use ix_testing::{Domain, format};
use serde_json::Value;

use crate::{
    JpegXsCpuEncoder, codestream_size,
    proto::{Config, Params},
};

const INPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d2001";
const OUTPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d2002";
const RECEIVED: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d2003";
const FIRST: u64 = 1000;
const PERIOD: u64 = 20_000_000;
/// The flow has 96x48 pixels.
const BITS_PER_PIXEL: f32 = 4.0;
const SIZE: usize = 96 * 48 * 4 / 8;

fn config(width: u32, height: u32) -> Config {
    let format = VideoFormat {
        pixel: Some(Pixel::V210.into()),
        width: Some(width),
        height: Some(height),
        rate: Some(Rational { numerator: Some(50), denominator: Some(1) }),
        ..VideoFormat::default()
    };
    Config { format: Some(format), bits_per_pixel: None, threads: None }
}

fn instance(config: &Config) -> Instance {
    Instance {
        name: "encoder".into(),
        outputs: vec![OutputFlow { output: "output".into(), flow_id: OUTPUT.into() }],
        config: Some(to_any(config)),
        connections: vec![Connection { input: "input".into(), flow_id: INPUT.into() }],
        schedule: vec![scheduled_params(0, &Params {})],
        assets: vec![],
        deadline_offset: 0,
    }
}

async fn apply(config: &Config) -> Applied {
    let domain = Domain::new();
    let mut test = FunctionTest::start::<JpegXsCpuEncoder>(&domain).await;
    test.apply(1, instance(config)).await
}

#[test]
fn calculates_the_size_of_a_codestream() {
    let size = |config: Config| codestream_size(&config.to_native().unwrap()).unwrap();
    assert_eq!(size(config(1920, 1080)), 1920 * 1080 * 3 / 8);
    assert_eq!(size(Config { bits_per_pixel: Some(1.5), ..config(3840, 2160) }), 3840 * 2160 * 3 / 16);
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_wrong_configs() {
    let alpha = |config: Config| {
        let format = config.format.map(|format| VideoFormat { pixel: Some(Pixel::V210a.into()), ..format });
        Config { format, ..config }
    };
    for (config, path) in [
        (config(1919, 1080), "config.format: the width"),
        (config(62, 1080), "config.format: the width"),
        (config(1920, 2), "config.format: the height"),
        (config(16384, 1080), "config.format: no level"),
        (alpha(config(1920, 1080)), "config.format.pixel: "),
        (Config { bits_per_pixel: Some(0.5), ..config(1920, 1080) }, "config.bits_per_pixel: "),
        (Config { bits_per_pixel: Some(37.0), ..config(1920, 1080) }, "config.bits_per_pixel: "),
        (Config { bits_per_pixel: Some(1.0), ..config(96, 48) }, "config.bits_per_pixel: a codestream has 576 bytes"),
        (Config { threads: Some(0), ..config(1920, 1080) }, "config.threads: "),
        (Config { threads: Some(65), ..config(1920, 1080) }, "config.threads: "),
    ] {
        let result = apply(&config).await;
        assert_eq!(result.outcome(), Outcome::Rejected);
        assert!(result.error.starts_with(path), "{result:?}");
    }
}

fn read_entry(reader: &mut Reader) -> (Entry, Vec<u8>) {
    let mut data = Vec::new();
    assert!(reader.wait(Duration::from_secs(5)).unwrap());
    let Read::Entry(entry) = reader.read(&mut data).unwrap() else { panic!("there is no entry") };
    (entry, data)
}

/// Sends an entry as RTP packets, and returns the entry that the receiver writes.
fn send_with_rtp(entry: &Entry, codestream: &[u8]) -> Vec<u8> {
    let rate = FrameRate { numerator: 50, denominator: 1 };
    let clock = Clock { rate: CLOCK_RATE };
    let color = Color { primaries: 1, transfer: 1, matrix: 1, is_full_range: false };
    let video = VideoInformation { frame_rate: rate, bit_rate: 1, color };
    let packetizer = JpegXsPacketizer::new(video, 530).unwrap();
    let mut sender = Sender::new(98, 1, 0, clock, Box::new(packetizer));

    let domain = Domain::new();
    let mut writer =
        Writer::create(domain.path(), RECEIVED, "", RingConfig { slot_count: 64, slot_size: 1024 }).unwrap();
    let mut reader = Reader::open(domain.path(), RECEIVED).unwrap();
    let config = ReceiverConfig {
        payload_type: 98,
        reorder_limit: Duration::from_millis(10),
        time_source: TimeSource::Timestamp,
    };
    let depacketizer = JpegXsDepacketizer::new(96, 48);
    let mut receiver = Receiver::<Vec<u8>>::new(config, clock, rate, 64, Box::new(depacketizer));
    let now = Now { monotonic: Instant::now(), tai: entry.info.presentation_time };
    let mut head = Head::EMPTY;
    for index in 0..sender.start(codestream, &entry.info).unwrap() {
        let range = sender.packet(index, &mut head);
        let packet = [head.bytes(), &codestream[range]].concat();
        receiver.receive(0, packet, now, &mut writer, &mut Vec::new());
    }
    let (received, data) = read_entry(&mut reader);
    assert_eq!(received.info.presentation_time, entry.info.presentation_time);
    data
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_codestreams_that_rtp_can_send() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let mut test = FunctionTest::start::<JpegXsCpuEncoder>(&domain).await;
    let config = Config { format: Some(format()), bits_per_pixel: Some(BITS_PER_PIXEL), threads: Some(2) };
    test.expect_applied(1, instance(&config)).await;
    test.expect_connected_input().await;
    let mut reader = Reader::open(domain.path(), OUTPUT).unwrap();
    let definition: Value = serde_json::from_str(reader.definition()).unwrap();
    assert_eq!(definition["media_type"], "video/jxsv");
    assert_eq!(definition["bit_rate"], (SIZE * 8 * 50).div_ceil(1000));

    for index in FIRST..FIRST + 20 {
        let grain = input.open(index).unwrap().unwrap();
        let words = unsafe { std::slice::from_raw_parts_mut(grain.data.cast::<u32>(), grain.size / 4) };
        for (position, word) in words.iter_mut().enumerate() {
            *word = (position as u32 + index as u32).wrapping_mul(0x9e37_79b9) & 0x3fff_ffff;
        }
        input.commit(Validity::Valid).unwrap();

        let (entry, codestream) = read_entry(&mut reader);
        assert_eq!(entry.info.presentation_time, (index * PERIOD) as i64);
        assert_eq!(codestream.len(), SIZE);
        let header = PictureHeader::parse(&codestream).unwrap();
        let expected = PictureHeader { size: SIZE as u32, profile: 0x4a40, level: 0x0406, width: 96, height: 48 };
        assert_eq!(header, expected);
        assert_eq!(send_with_rtp(&entry, &codestream), codestream);
    }
}
