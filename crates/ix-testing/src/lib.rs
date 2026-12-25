//! Helpers for tests: a temporary MXL domain with small flows, and a media function without a GPU.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use ix_core::{
    Availability, Loop, MediaFunction, Result, Setup, Validity,
    mxl::Instance,
    processor::{Info, Processor},
    sink::FlowSink,
    source::FlowSource,
    video::{Accepts, Location, check_format},
};
use ix_proto::InvalidField;
use ix_proto::v1::{Pixel, Rational, VideoFormat};
use serde_json::{Value, json};

pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/ix.testing.v1.rs"));
}

const WIDTH: u32 = 96;
const HEIGHT: u32 = 48;

/// A temporary domain. Dropping it removes the directory.
pub struct Domain {
    path: PathBuf,
    pub mxl: Arc<Instance>,
}

impl Domain {
    pub fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = PathBuf::from(format!("/dev/shm/ix-testing-{}-{count}", std::process::id()));
        std::fs::create_dir_all(&path).expect("the domain can be created");
        let mxl = Instance::open(&path).expect("MXL can open the domain");
        Self { path, mxl }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Creates a flow with the format of `format`. Dropping the sink removes the flow.
    pub fn create_flow(&self, id: &str) -> FlowSink {
        self.create_flow_with_rate(id, 50)
    }

    pub fn create_flow_with_rate(&self, id: &str, rate: u32) -> FlowSink {
        FlowSink::create(self.mxl.clone(), &definition(id, rate)).expect("the flow can be created")
    }

    /// Waits until the flow exists.
    pub fn open_flow(&self, id: &str) -> FlowSource {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match FlowSource::open(self.mxl.clone(), id) {
                Ok(source) => return source,
                Err(error) if Instant::now() > deadline => panic!("cannot open the flow {id}: {error}"),
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }
}

impl Default for Domain {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Domain {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

pub fn format() -> VideoFormat {
    VideoFormat {
        pixel: Some(Pixel::V210.into()),
        width: Some(WIDTH),
        height: Some(HEIGHT),
        rate: Some(Rational { numerator: Some(50), denominator: Some(1) }),
        ..VideoFormat::default()
    }
}

fn definition(id: &str, rate: u32) -> Value {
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

/// Waits for a grain and returns its first byte. Is empty if the grain is lost.
pub fn read(source: &mut FlowSource, index: u64) -> Option<u8> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match source.check(index).expect("the flow can be read") {
            Availability::Ready => {
                return source.grain(index).expect("the flow can be read").map(|grain| unsafe { *grain.data });
            }
            Availability::Pending if Instant::now() < deadline => std::thread::sleep(Duration::from_micros(200)),
            Availability::Pending => panic!("the grain {index} was not written"),
            Availability::Lost | Availability::Closed => return None,
        }
    }
}

/// A media function that inverts each byte and adds the parameter `offset`. It has the input
/// `input` and the output `output`, both on the host.
pub struct Invert;

struct Process;

impl Processor<proto::native::ix_testing_params, ()> for Process {
    fn process(&mut self, info: Info<proto::native::ix_testing_params, ()>) -> Result<()> {
        for offset in 0..info.inputs[0].layout.size() {
            unsafe {
                let inverted = !*info.inputs[0].planes[0].add(offset);
                *info.outputs[0].planes[0].add(offset) = inverted.wrapping_add(info.params.offset as u8);
            }
        }
        Ok(())
    }
}

impl MediaFunction for Invert {
    const NAME: &str = "testing-invert";
    const VERSION: &str = env!("CARGO_PKG_VERSION");
    type Config = proto::Config;
    type Params = proto::Params;

    fn check(config: &proto::native::ix_testing_config) -> std::result::Result<(), InvalidField> {
        check_format(&config.format, "format")
    }

    fn setup(
        config: &proto::native::ix_testing_config,
        setup: &mut Setup<proto::native::ix_testing_params>,
    ) -> Result<()> {
        let input = setup.video_input("input", Location::Host, Accepts::Only(config.format))?;
        let output = setup.video_output("output", Location::Host, &config.format)?;
        setup.follow(
            input,
            Loop {
                inputs: vec![input],
                outputs: vec![output],
                tables: vec![],
                assets: vec![],
                prepare: |_, _: &_, _: &_, _: &_| (),
                process: Process,
            },
        )
    }
}
