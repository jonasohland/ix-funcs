use std::{
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{Receiver, channel},
    },
    time::{Duration, Instant},
};

use ix_core::{
    AssetId, Availability, Context, Event, Loop, Result, Running, Schedule, Setup, Stats, Validity,
    mxl::Instance,
    processor::{Info, Processor},
    sink::FlowSink,
    source::FlowSource,
    video::{self, Accepts, Location, VideoFormat},
};
use ix_proto::{InvalidField, ToNative};
use serde_json::{Value, json};

pub const INPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1a01";
pub const OUTPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1a02";
pub const OTHER: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1a03";

pub struct Domain(PathBuf);

impl Domain {
    pub fn new(name: &str) -> Self {
        let path = PathBuf::from(format!("/dev/shm/ix-core-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn open(&self) -> Arc<Instance> {
        Instance::open(&self.0).unwrap()
    }
}

impl Drop for Domain {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn definition(id: &str) -> Value {
    let plane = |name: &str, width: u32| json!({"name": name, "width": width, "height": 48, "bit_depth": 10});
    json!({
        "description": "test", "id": id, "label": "test", "parents": [],
        "tags": {"urn:x-nmos:tag:grouphint/v1.0": [format!("{id}:Video")]},
        "format": "urn:x-nmos:format:video", "media_type": "video/v210",
        "grain_rate": {"numerator": 50, "denominator": 1},
        "frame_width": 96, "frame_height": 48, "interlace_mode": "progressive", "colorspace": "BT709",
        "components": [plane("Y", 96), plane("Cb", 48), plane("Cr", 48)]
    })
}

pub fn format() -> VideoFormat {
    video::from_definition(&definition(INPUT)).unwrap()
}

/// Inverts the samples and adds the parameter.
pub struct InvertOnCpu;

impl Processor<u8, ()> for InvertOnCpu {
    fn process(&mut self, info: Info<u8, ()>) -> Result<()> {
        let ([input], [output]) = (info.inputs, info.outputs) else { unreachable!() };
        for offset in 0..input.layout.size() {
            unsafe { *output.planes[0].add(offset) = (!*input.planes[0].add(offset)).wrapping_add(*info.params) };
        }
        Ok(())
    }
}

pub fn setup(domain: &Domain) -> Setup<u8> {
    Setup::new(Context {
        mxl: domain.open(),
        name: "test".into(),
        gpu: None,
        outputs: vec![("output".into(), OUTPUT.into())],
    })
}

pub fn follow(setup: &mut Setup<u8>, assets: Vec<AssetId>, process: impl Processor<u8, ()> + 'static) {
    let input = setup.video_input("input", Location::Host, Accepts::Only(format())).unwrap();
    let output = setup.video_output("output", Location::Host, &format()).unwrap();
    let declaration = Loop {
        inputs: vec![input],
        outputs: vec![output],
        tables: vec![],
        assets,
        prepare: |_, _: &u8, _: &_, _: &_| (),
        process,
    };
    setup.follow(input, declaration).unwrap();
}

pub struct Function {
    pub running: Running<u8>,
    events: Receiver<Event>,
}

impl Function {
    pub fn new(setup: Setup<u8>) -> Self {
        let (sender, events) = channel();
        let running = setup.start(Schedule::constant(0), move |event| sender.send(event).unwrap()).unwrap();
        Self { running, events }
    }

    pub fn start(domain: &Domain) -> Self {
        let mut setup = setup(domain);
        follow(&mut setup, vec![], InvertOnCpu);
        Self::new(setup)
    }

    pub fn connected(domain: &Domain) -> Self {
        let function = Self::start(domain);
        function.connect();
        function
    }

    pub fn connect(&self) {
        self.running.connect("input", INPUT).unwrap();
        assert_eq!(self.event(), Event::Connected { input: "input".into(), flow_id: INPUT.into() });
    }

    pub fn event(&self) -> Event {
        self.events.recv_timeout(Duration::from_secs(2)).unwrap()
    }

    pub fn stop(self) -> Stats {
        self.running.stop().unwrap().remove(0)
    }
}

pub fn write(sink: &mut FlowSink, index: u64, value: u8) {
    let grain = sink.open(index).unwrap().expect("the index is after the head");
    unsafe { grain.data.write_bytes(value, grain.size) };
    sink.commit(Validity::Valid).unwrap();
}

pub fn wait_for(source: &mut FlowSource, index: u64) -> Availability {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match source.check(index).unwrap() {
            Availability::Pending if Instant::now() < deadline => std::thread::sleep(Duration::from_micros(200)),
            other => return other,
        }
    }
}

pub fn first_byte(source: &mut FlowSource, index: u64) -> u8 {
    unsafe { *source.grain(index).unwrap().unwrap().data }
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct Row {
    #[prost(uint32, optional, tag = "1")]
    pub value: Option<u32>,
}

impl prost::Name for Row {
    const NAME: &'static str = "Row";
    const PACKAGE: &'static str = "test";
}

impl ToNative for Row {
    type Native = u32;

    fn to_native(&self) -> Result<u32, InvalidField> {
        Ok(self.value.unwrap_or(0))
    }
}
