use std::time::{Duration, Instant};

use ix_core::{
    Availability, Validity,
    sink::FlowSink,
    source::{FlowSource, Source},
};
use ix_proto::v1::{Pixel, Rational, VideoFormat};
use serde_json::{Value, json};

const WIDTH: u32 = 96;
const HEIGHT: u32 = 48;

pub fn format() -> VideoFormat {
    VideoFormat {
        pixel: Some(Pixel::V210.into()),
        width: Some(WIDTH),
        height: Some(HEIGHT),
        rate: Some(Rational { numerator: Some(50), denominator: Some(1) }),
        ..VideoFormat::default()
    }
}

/// The definition has no attributes for the transfer characteristic and the range.
pub fn definition(id: &str, rate: u32) -> Value {
    let plane = |name: &str, width: u32| json!({"name": name, "width": width, "height": HEIGHT, "bit_depth": 10});
    json!({
        "description": "test", "id": id, "label": "test", "parents": [],
        "tags": {"urn:x-nmos:tag:grouphint/v1.0": [format!("{id}:Video")]},
        "format": "urn:x-nmos:format:video", "media_type": "video/v210",
        "grain_rate": {"numerator": rate, "denominator": 1},
        "frame_width": WIDTH, "frame_height": HEIGHT, "interlace_mode": "progressive", "colorspace": "BT709",
        "components": [plane("Y", WIDTH), plane("Cb", WIDTH / 2), plane("Cr", WIDTH / 2)]
    })
}

/// Writes a grain in which all bytes have the same value.
pub fn write(sink: &mut FlowSink, index: u64, value: u8) {
    let grain = sink.open(index).expect("the grain can be opened").expect("the index is after the head");
    unsafe { grain.data.write_bytes(value, grain.size) };
    sink.commit(Validity::Valid).expect("the grain can be committed");
}

/// Waits until the grain or block is ready or can no longer be read.
pub fn wait_for(source: &mut impl Source, index: u64) -> Availability {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match source.check(index).expect("the flow can be read") {
            Availability::Pending if Instant::now() < deadline => std::thread::sleep(Duration::from_micros(200)),
            Availability::Pending => panic!("the index {index} was not written"),
            availability => return availability,
        }
    }
}

/// Waits for a grain and returns its first byte. Is empty if the grain is lost.
pub fn read(source: &mut FlowSource, index: u64) -> Option<u8> {
    match wait_for(source, index) {
        Availability::Ready => source.grain(index).expect("the flow can be read").map(|grain| unsafe { *grain.data }),
        _ => None,
    }
}
