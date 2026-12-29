use ix_control::v1::{Connection, Instance, OutputFlow, Result as Applied, input_status, result::Outcome};
use ix_core::{
    Availability, Validity,
    packets::CodedVideo,
    sink::FlowSink,
    source::FlowSource,
    video::{VideoFormat as NativeFormat, to_definition},
};
use ix_function_testing::{FunctionTest, scheduled_params, to_any};
use ix_packet_flow::{EntryInfo, Read, Reader, Writer};
use ix_proto::{
    ToNative,
    v1::{Pixel, Rational, VideoFormat},
};
use ix_testing::{Domain, wait_for};
use jpeg_xs_cpu_encoder::{JpegXsCpuEncoder, proto as encoder};

use crate::{
    JpegXsCpuDecoder, max_size,
    proto::{Config, Params},
};

const PICTURES: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d2101";
const PACKETS: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d2102";
const OUTPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d2103";
const FIRST: u64 = 1000;
const PERIOD: u64 = 20_000_000;
const WIDTH: u32 = 384;
const HEIGHT: u32 = 216;
const MAX_DIFFERENCE: u32 = 8;

fn format(width: u32, height: u32) -> VideoFormat {
    VideoFormat {
        pixel: Some(Pixel::V210.into()),
        width: Some(width),
        height: Some(height),
        rate: Some(Rational { numerator: Some(50), denominator: Some(1) }),
        ..VideoFormat::default()
    }
}

fn config(width: u32, height: u32) -> Config {
    Config { format: Some(format(width, height)), max_bits_per_pixel: None, threads: None }
}

fn instance(config: &Config) -> Instance {
    Instance {
        name: "decoder".into(),
        outputs: vec![OutputFlow { output: "output".into(), flow_id: OUTPUT.into() }],
        config: Some(to_any(config)),
        connections: vec![Connection { input: "input".into(), flow_id: PACKETS.into() }],
        schedule: vec![scheduled_params(0, &Params {})],
        assets: vec![],
        deadline_offset: 0,
    }
}

fn encoder_instance(width: u32, height: u32, bits_per_pixel: f32) -> Instance {
    let config =
        encoder::Config { format: Some(format(width, height)), bits_per_pixel: Some(bits_per_pixel), threads: None };
    Instance {
        name: "encoder".into(),
        outputs: vec![OutputFlow { output: "output".into(), flow_id: PACKETS.into() }],
        config: Some(to_any(&config)),
        connections: vec![Connection { input: "input".into(), flow_id: PICTURES.into() }],
        schedule: vec![scheduled_params(0, &encoder::Params {})],
        assets: vec![],
        deadline_offset: 0,
    }
}

async fn apply(config: &Config) -> Applied {
    let domain = Domain::new();
    let mut test = FunctionTest::start::<JpegXsCpuDecoder>(&domain).await;
    test.apply(1, instance(config)).await
}

#[test]
fn calculates_the_maximum_size_of_a_codestream() {
    let size = |config: Config| max_size(&config.to_native().unwrap());
    assert_eq!(size(config(1920, 1080)), 1920 * 1080 / 2);
    assert_eq!(size(Config { max_bits_per_pixel: Some(1.5), ..config(3840, 2160) }), 3840 * 2160 * 3 / 16);
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_wrong_configs() {
    let alpha = |config: Config| {
        let format = config.format.map(|format| VideoFormat { pixel: Some(Pixel::V210a.into()), ..format });
        Config { format, ..config }
    };
    for (config, path) in [
        (config(1919, 1080), "config.format.width: "),
        (alpha(config(1920, 1080)), "config.format.pixel: "),
        (Config { max_bits_per_pixel: Some(0.5), ..config(1920, 1080) }, "config.max_bits_per_pixel: "),
        (Config { max_bits_per_pixel: Some(37.0), ..config(1920, 1080) }, "config.max_bits_per_pixel: "),
        (Config { threads: Some(0), ..config(1920, 1080) }, "config.threads: "),
        (Config { threads: Some(65), ..config(1920, 1080) }, "config.threads: "),
    ] {
        let result = apply(&config).await;
        assert_eq!(result.outcome(), Outcome::Rejected);
        assert!(result.error.starts_with(path), "{result:?}");
    }
}

/// Smooth waves and an edge, which are different for each index. The width is a multiple of 48.
fn picture(width: u32, height: u32, index: u64) -> Vec<u32> {
    let mut words = vec![0; width as usize / 48 * 32 * height as usize];
    let samples_per_line = width as usize * 2;
    for (position, word) in words.iter_mut().enumerate() {
        for part in 0..3 {
            let sample = position * 3 + part;
            let (x, y) = (sample % samples_per_line, sample / samples_per_line);
            let wave = 200.0 * ((x as f64 + index as f64 * 40.0) / 90.0).sin() * ((y as f64) / 17.0).cos();
            let edge = if x > samples_per_line / 3 { 100.0 } else { 0.0 };
            *word |= ((400.0 + wave + edge) as u32) << (part * 10);
        }
    }
    words
}

fn write_picture(sink: &mut FlowSink, index: u64, words: &[u32]) {
    let grain = sink.open(index).unwrap().unwrap();
    assert_eq!(grain.size, words.len() * 4);
    unsafe { grain.data.cast::<u32>().copy_from_nonoverlapping(words.as_ptr(), words.len()) };
    sink.commit(Validity::Valid).unwrap();
}

/// Is empty if the grain is invalid or lost.
fn read_picture(source: &mut FlowSource, index: u64) -> Option<Vec<u32>> {
    if wait_for(source, index) != Availability::Ready {
        return None;
    }
    let grain = source.grain(index).unwrap()?;
    Some(unsafe { std::slice::from_raw_parts(grain.data.cast::<u32>(), grain.size / 4) }.to_vec())
}

fn max_difference(a: &[u32], b: &[u32]) -> u32 {
    assert_eq!(a.len(), b.len());
    let samples = |word: &u32| [0, 10, 20].map(|shift| word >> shift & 0x3ff);
    a.iter().flat_map(samples).zip(b.iter().flat_map(samples)).map(|(a, b)| a.abs_diff(b)).max().unwrap()
}

fn expect_picture(source: &mut FlowSource, index: u64, expected: &[u32]) {
    let picture = read_picture(source, index).unwrap_or_else(|| panic!("the grain {index} is not valid"));
    let difference = max_difference(&picture, expected);
    assert!(difference <= MAX_DIFFERENCE, "a sample of the grain {index} differs by {difference}");
}

fn create_pictures(domain: &Domain, width: u32, height: u32) -> FlowSink {
    let format: NativeFormat = format(width, height).to_native().unwrap();
    let definition = to_definition(&format, PICTURES, "test", "pictures");
    FlowSink::create(domain.mxl.clone(), &definition).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn decodes_what_the_encoder_writes() {
    for (width, height, count) in [(WIDTH, HEIGHT, 20), (1920, 1080, 2)] {
        let domain = Domain::new();
        let mut pictures = create_pictures(&domain, width, height);
        let mut encoder = FunctionTest::start::<JpegXsCpuEncoder>(&domain).await;
        encoder.expect_applied(1, encoder_instance(width, height, 4.0)).await;
        encoder.expect_connected_input().await;
        let mut decoder = FunctionTest::start::<JpegXsCpuDecoder>(&domain).await;
        decoder.expect_applied(1, instance(&config(width, height))).await;
        decoder.expect_connected_input().await;
        let mut output = domain.open_flow(OUTPUT);

        for index in FIRST..FIRST + count {
            let picture = picture(width, height, index);
            write_picture(&mut pictures, index, &picture);
            expect_picture(&mut output, index, &picture);
        }
    }
}

/// The codestream that the encoder function writes for the picture with this index.
async fn encode(width: u32, height: u32, bits_per_pixel: f32, index: u64) -> Vec<u8> {
    let domain = Domain::new();
    let mut pictures = create_pictures(&domain, width, height);
    let mut test = FunctionTest::start::<JpegXsCpuEncoder>(&domain).await;
    test.expect_applied(1, encoder_instance(width, height, bits_per_pixel)).await;
    test.expect_connected_input().await;
    let mut reader = Reader::open(domain.path(), PACKETS).unwrap();
    write_picture(&mut pictures, index, &picture(width, height, index));
    let mut data = Vec::new();
    assert!(reader.wait(std::time::Duration::from_secs(5)).unwrap());
    assert!(matches!(reader.read(&mut data).unwrap(), Read::Entry(_)));
    data
}

fn create_packets(domain: &Domain, max_bits_per_pixel: usize) -> Writer {
    let video = CodedVideo {
        format: format(WIDTH, HEIGHT).to_native().unwrap(),
        media_type: "video/jxsv",
        max_size: (WIDTH * HEIGHT) as usize * max_bits_per_pixel / 8,
    };
    let definition = video.to_definition(PACKETS, "test", "packets").to_string();
    Writer::create(domain.path(), PACKETS, &definition, video.ring().unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn continues_after_codestreams_with_errors() {
    let good = encode(WIDTH, HEIGHT, 4.0, FIRST).await;
    let expected = picture(WIDTH, HEIGHT, FIRST);
    let changed = |position: usize, value: u8| {
        let mut codestream = good.clone();
        codestream[position] = value;
        codestream
    };
    let damaged = [
        vec![0xff],
        vec![0; good.len()],
        good[..100].to_vec(),
        good[..good.len() / 2].to_vec(),
        // The wavelet levels.
        changed(34, 0x77),
        // The number of components.
        changed(26, 4),
        // The start of the first slice and of its first precinct.
        changed(good.windows(2).position(|bytes| bytes == [0xff, 0x20]).unwrap() + 1, 0),
        changed(good.windows(2).position(|bytes| bytes == [0xff, 0x20]).unwrap() + 6, 0xff),
        // Another size.
        encode(192, 108, 4.0, FIRST).await,
    ];
    let domain = Domain::new();
    let mut packets = create_packets(&domain, 4);
    let mut test = FunctionTest::start::<JpegXsCpuDecoder>(&domain).await;
    test.expect_applied(1, instance(&config(WIDTH, HEIGHT))).await;
    test.expect_connected_input().await;
    let mut output = domain.open_flow(OUTPUT);

    let mut index = FIRST;
    let mut write = |codestream: &[u8]| {
        let time = (index * PERIOD) as i64;
        let info = EntryInfo { presentation_time: time, keyframe: true, end_of_frame: true, ..EntryInfo::default() };
        packets.write(codestream, info).unwrap();
        index += 1;
        index - 1
    };
    for (number, codestream) in damaged.iter().enumerate() {
        let index = write(codestream);
        assert!(read_picture(&mut output, index).is_none(), "the damaged codestream {number}");
        // Every second time, an error follows another one.
        if number % 2 == 0 {
            let index = write(&good);
            expect_picture(&mut output, index, &expected);
        }
    }
    let index = write(&good);
    expect_picture(&mut output, index, &expected);
}

/// The sublevel in the picture header is different.
#[tokio::test(flavor = "multi_thread")]
async fn accepts_a_changed_picture_header() {
    let codestreams = [encode(WIDTH, HEIGHT, 3.0, FIRST).await, encode(WIDTH, HEIGHT, 4.0, FIRST + 1).await];
    let domain = Domain::new();
    let mut packets = create_packets(&domain, 4);
    let mut test = FunctionTest::start::<JpegXsCpuDecoder>(&domain).await;
    test.expect_applied(1, instance(&config(WIDTH, HEIGHT))).await;
    test.expect_connected_input().await;
    let mut output = domain.open_flow(OUTPUT);
    for (index, number) in (FIRST..).zip([0, 0, 1, 1, 0, 1]) {
        let info = EntryInfo { presentation_time: (index * PERIOD) as i64, keyframe: true, ..EntryInfo::default() };
        packets.write(&codestreams[number], info).unwrap();
        expect_picture(&mut output, index, &picture(WIDTH, HEIGHT, FIRST + number as u64));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn does_not_accept_a_higher_bit_rate() {
    let domain = Domain::new();
    let _packets = create_packets(&domain, 5);
    let mut test = FunctionTest::start::<JpegXsCpuDecoder>(&domain).await;
    test.expect_applied(1, instance(&config(WIDTH, HEIGHT))).await;
    test.expect_input(input_status::State::NotAccepted).await;
}
