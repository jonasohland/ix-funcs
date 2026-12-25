//! Runs a loop on the CPU with a temporary MXL domain.

use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, channel},
    time::{Duration, Instant},
};

use ix_core::{
    Asset, Availability, Context, Error, Event, Loop, Need, Raw, Result, Running, Schedule, Setup, Validity,
    follow::Stats,
    mxl::Instance,
    processor::{Info, Processor, Slot, Slots},
    sink::FlowSink,
    source::FlowSource,
    video::{self, Accepts, Location, VideoFormat},
};
use ix_proto::{InvalidField, ToNative, v1::Rational};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const INPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1a01";
const OUTPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1a02";
const OTHER: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1a03";
const MISSING: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1a04";
const GRAIN_PERIOD: Duration = Duration::from_millis(5);

struct Domain(PathBuf);

impl Domain {
    fn new(name: &str) -> Self {
        let path = PathBuf::from(format!("/dev/shm/ix-core-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Domain {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn definition(id: &str) -> Value {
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

fn format() -> VideoFormat {
    video::from_definition(&definition(INPUT)).unwrap()
}

/// Inverts the samples and adds the parameter.
struct InvertOnCpu;

impl Processor<u8, ()> for InvertOnCpu {
    fn process(&mut self, info: Info<u8, ()>) -> Result<()> {
        let ([input], [output]) = (info.inputs, info.outputs) else { unreachable!() };
        for offset in 0..input.layout.size() {
            unsafe { *output.planes[0].add(offset) = (!*input.planes[0].add(offset)).wrapping_add(*info.params) };
        }
        Ok(())
    }
}

fn setup(domain: &Domain) -> Setup<u8> {
    Setup::new(Context {
        mxl: Instance::open(&domain.0).unwrap(),
        name: "test".into(),
        gpu: None,
        outputs: vec![("output".into(), OUTPUT.into())],
    })
}

struct Function {
    running: Running<u8>,
    events: Receiver<Event>,
}

impl Function {
    fn start(domain: &Domain) -> Self {
        let mut setup = setup(domain);
        let input = setup.video_input("input", Location::Host, Accepts::Only(format())).unwrap();
        let output = setup.video_output("output", Location::Host, &format()).unwrap();
        let declaration = Loop {
            inputs: vec![input],
            outputs: vec![output],
            tables: vec![],
            assets: vec![],
            prepare: |_, _: &u8, _: &_, _: &_| (),
            process: InvertOnCpu,
        };
        setup.follow(input, declaration).unwrap();
        let (sender, events) = channel();
        let running = setup.start(Schedule::constant(0), move |event| sender.send(event).unwrap()).unwrap();
        Self { running, events }
    }

    fn connected(domain: &Domain) -> Self {
        let function = Self::start(domain);
        function.running.connect("input", INPUT).unwrap();
        assert_eq!(function.event(), Event::Connected { input: "input".into(), flow_id: INPUT.into() });
        function
    }

    fn event(&self) -> Event {
        self.events.recv_timeout(Duration::from_secs(2)).unwrap()
    }

    fn stop(self) -> Stats {
        self.running.stop().unwrap().remove(0)
    }
}

fn write(sink: &mut FlowSink, index: u64, value: u8) {
    let grain = sink.open(index).unwrap().expect("the index is after the head");
    unsafe { grain.data.write_bytes(value, grain.size) };
    sink.commit(Validity::Valid).unwrap();
}

fn wait_for(source: &mut FlowSource, index: u64) -> Availability {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match source.check(index).unwrap() {
            Availability::Pending if Instant::now() < deadline => std::thread::sleep(Duration::from_micros(200)),
            other => return other,
        }
    }
}

fn first_byte(source: &mut FlowSource, index: u64) -> u8 {
    unsafe { *source.grain(index).unwrap().unwrap().data }
}

#[test]
fn processes_each_grain_and_passes_on_lost_ones() {
    let domain = Domain::new("follow");
    let instance = Instance::open(&domain.0).unwrap();
    let mut writer = FlowSink::create(instance.clone(), &definition(INPUT)).unwrap();
    write(&mut writer, 1000, 0);
    let function = Function::connected(&domain);
    let mut reader = FlowSource::open(instance, OUTPUT).unwrap();
    assert_eq!(wait_for(&mut reader, 1000), Availability::Ready);

    for index in 1001..=1100 {
        // The writer skips one grain, which MXL marks as invalid.
        if index == 1050 {
            continue;
        }
        write(&mut writer, index, index as u8);
        if index == 1051 {
            assert_eq!(wait_for(&mut reader, 1050), Availability::Lost);
        }
        assert_eq!(wait_for(&mut reader, index), Availability::Ready);
        assert_eq!(first_byte(&mut reader, index), !(index as u8));
    }

    let stats = function.stop();
    assert_eq!((stats.grains, stats.lost, stats.overwritten, stats.dropped), (100, 1, 0, 0));
}

#[test]
fn waits_for_the_counter_of_the_flow() {
    let domain = Domain::new("wait");
    let instance = Instance::open(&domain.0).unwrap();
    let mut writer = FlowSink::create(instance.clone(), &definition(INPUT)).unwrap();
    write(&mut writer, 1000, 0);
    let function = Function::connected(&domain);
    let mut reader = FlowSource::open(instance, OUTPUT).unwrap();

    let mut slowest = Duration::ZERO;
    for index in 1001..=1050 {
        std::thread::sleep(GRAIN_PERIOD);
        let start = Instant::now();
        write(&mut writer, index, 0);
        assert_eq!(wait_for(&mut reader, index), Availability::Ready);
        slowest = slowest.max(start.elapsed());
    }
    function.stop();
    // Without a wake-up, the loop continues after 100 ms.
    assert!(slowest < Duration::from_millis(50), "{slowest:?}");
}

#[test]
fn a_new_writer_does_not_expose_old_grains() {
    let domain = Domain::new("restart");
    let instance = Instance::open(&domain.0).unwrap();
    let mut writer = FlowSink::create(instance, &definition(INPUT)).unwrap();
    for index in 1000..=1020 {
        write(&mut writer, index, 1);
    }
    // As after a crash, the flow is not released.
    std::mem::forget(writer);

    let instance = Instance::open(&domain.0).unwrap();
    let mut writer = FlowSink::create(instance.clone(), &definition(INPUT)).unwrap();
    assert!(writer.open(1020).unwrap().is_none());
    write(&mut writer, 1025, 2);

    let mut reader = FlowSource::open(instance, INPUT).unwrap();
    assert_eq!(reader.check(1020).unwrap(), Availability::Ready);
    for index in 1021..1025 {
        assert_eq!(reader.check(index).unwrap(), Availability::Lost, "{index}");
    }
    assert_eq!(first_byte(&mut reader, 1025), 2);
}

#[test]
fn starts_with_the_first_grain_of_an_empty_flow() {
    let domain = Domain::new("empty");
    let instance = Instance::open(&domain.0).unwrap();
    let mut writer = FlowSink::create(instance.clone(), &definition(INPUT)).unwrap();
    let function = Function::connected(&domain);
    let mut reader = FlowSource::open(instance, OUTPUT).unwrap();
    std::thread::sleep(Duration::from_millis(20));

    write(&mut writer, 1000, 7);
    assert_eq!(wait_for(&mut reader, 1000), Availability::Ready);
    let stats = function.stop();
    assert_eq!((stats.grains, stats.lost), (1, 0));
}

#[test]
fn continues_after_the_input_was_closed() {
    let domain = Domain::new("reopen");
    let instance = Instance::open(&domain.0).unwrap();
    let mut writer = FlowSink::create(instance.clone(), &definition(INPUT)).unwrap();
    write(&mut writer, 1000, 1);
    let function = Function::connected(&domain);
    let mut reader = FlowSource::open(instance.clone(), OUTPUT).unwrap();
    assert_eq!(wait_for(&mut reader, 1000), Availability::Ready);

    // Removes the flow.
    drop(writer);
    assert_eq!(function.event(), Event::Closed { input: "input".into(), flow_id: INPUT.into() });
    let mut writer = FlowSink::create(instance, &definition(INPUT)).unwrap();
    write(&mut writer, 1005, 2);
    function.running.connect("input", INPUT).unwrap();
    assert_eq!(wait_for(&mut reader, 1005), Availability::Ready);
    assert_eq!(first_byte(&mut reader, 1005), !2);
    assert_eq!(reader.check(1003).unwrap(), Availability::Lost);
    let stats = function.stop();
    assert_eq!((stats.grains, stats.lost), (2, 0));
}

#[test]
fn a_schedule_takes_effect_at_its_time() {
    let domain = Domain::new("schedule");
    let instance = Instance::open(&domain.0).unwrap();
    let mut writer = FlowSink::create(instance.clone(), &definition(INPUT)).unwrap();
    write(&mut writer, 1000, 0);
    let mut function = Function::connected(&domain);
    let mut reader = FlowSource::open(instance, OUTPUT).unwrap();
    assert_eq!(wait_for(&mut reader, 1000), Availability::Ready);

    let time = |index: u64| index * 20_000_000;
    function.running.set_schedule(Schedule::new(vec![(0, 1), (time(1003), 2), (time(1005) + 1, 3)]).unwrap());
    for (index, expected) in [(1001, 0), (1002, 0), (1003, 1), (1004, 1), (1005, 1), (1006, 2)] {
        write(&mut writer, index, 0);
        assert_eq!(wait_for(&mut reader, index), Availability::Ready);
        assert_eq!(first_byte(&mut reader, index), expected, "{index}");
    }

    // The previous set is used until the first time in the new schedule.
    function.running.set_schedule(Schedule::new(vec![(time(1008), 4)]).unwrap());
    for (index, expected) in [(1007, 2), (1008, 3)] {
        write(&mut writer, index, 0);
        assert_eq!(wait_for(&mut reader, index), Availability::Ready);
        assert_eq!(first_byte(&mut reader, index), expected, "{index}");
    }
    function.stop();

    assert!(matches!(Schedule::<u8>::new(vec![]), Err(Error::Setup(_))));
    assert!(matches!(Schedule::new(vec![(2, 0), (1, 0)]), Err(Error::Setup(_))));
}

#[test]
fn an_input_keeps_its_flow_if_a_new_one_is_not_accepted() {
    let domain = Domain::new("format");
    let instance = Instance::open(&domain.0).unwrap();
    let mut writer = FlowSink::create(instance.clone(), &definition(INPUT)).unwrap();
    let mut other = definition(OTHER);
    other["grain_rate"]["numerator"] = json!(25);
    let _other = FlowSink::create(instance.clone(), &other).unwrap();
    let function = Function::connected(&domain);

    assert!(matches!(function.running.connect("input", OTHER), Err(Error::Format(_))));
    assert!(matches!(function.running.connect("input", MISSING), Err(Error::Mxl(_))));
    assert!(matches!(function.running.connect("other", INPUT), Err(Error::Setup(_))));

    let mut reader = FlowSource::open(instance, OUTPUT).unwrap();
    write(&mut writer, 1000, 1);
    assert_eq!(wait_for(&mut reader, 1000), Availability::Ready);
    function.stop();
}

#[test]
fn continues_an_output_flow_without_color_attributes() {
    let domain = Domain::new("color");
    let instance = Instance::open(&domain.0).unwrap();
    // Like after a crash of the writer, the flow is not removed.
    std::mem::forget(FlowSink::create(instance.clone(), &definition(OUTPUT)).unwrap());
    Function::start(&domain).stop();

    let mut other = definition(OTHER);
    std::mem::forget(FlowSink::create(instance.clone(), &other).unwrap());
    other["transfer_characteristic"] = json!("HLG");
    assert!(matches!(FlowSink::create(instance, &other), Err(Error::Unsupported(_))));
}

#[test]
fn changes_and_removes_a_connection() {
    let domain = Domain::new("connect");
    let instance = Instance::open(&domain.0).unwrap();
    let mut writer = FlowSink::create(instance.clone(), &definition(INPUT)).unwrap();
    let mut other = FlowSink::create(instance.clone(), &definition(OTHER)).unwrap();
    write(&mut writer, 1000, 1);
    write(&mut other, 1001, 2);
    let function = Function::connected(&domain);
    let mut reader = FlowSource::open(instance, OUTPUT).unwrap();
    assert_eq!(wait_for(&mut reader, 1000), Availability::Ready);

    function.running.connect("input", OTHER).unwrap();
    assert_eq!(wait_for(&mut reader, 1001), Availability::Ready);
    assert_eq!(first_byte(&mut reader, 1001), !2);

    assert_eq!(function.event(), Event::Connected { input: "input".into(), flow_id: OTHER.into() });
    function.running.disconnect("input").unwrap();
    assert_eq!(function.event(), Event::Disconnected { input: "input".into() });
    write(&mut other, 1002, 2);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(reader.check(1002).unwrap(), Availability::Pending);
    assert_eq!(function.stop().grains, 2);
}

#[derive(Clone, PartialEq, prost::Message)]
struct Row {
    #[prost(uint32, optional, tag = "1")]
    value: Option<u32>,
}

impl prost::Name for Row {
    const NAME: &'static str = "Row";
    const PACKAGE: &'static str = "test";
}

impl ToNative for Row {
    type Native = u32;

    fn to_native(&self) -> std::result::Result<u32, InvalidField> {
        Ok(self.value.unwrap_or(0))
    }
}

#[test]
fn setup_rejects_wrong_declarations() {
    struct Declared;
    impl Processor<u8, ()> for Declared {
        fn slots(&self) -> Option<Slots> {
            let slot = |name: &str| vec![Slot { name: name.into(), location: Location::Host }];
            Some(Slots { inputs: slot("fill"), outputs: slot("output"), tables: vec![], assets: vec![] })
        }

        fn process(&mut self, _: Info<u8, ()>) -> Result<()> {
            Ok(())
        }
    }
    let message = |error: Option<Error>| match error {
        Some(Error::Setup(message)) => message,
        other => panic!("{other:?}"),
    };
    let accepts = || Accepts::Only(format());
    let prepare = |_, _: &u8, _: &_, _: &_| ();
    let domain = Domain::new("setup");

    let mut setup1 = setup(&domain);
    let input = setup1.video_input("input", Location::Host, accepts()).unwrap();
    assert!(message(setup1.video_input("input", Location::Host, accepts()).err()).contains("two inputs"));
    assert!(message(setup1.video_input("gpu", Location::Gpu, accepts()).err()).contains("no GPU"));
    assert!(message(setup1.video_output("other", Location::Host, &format()).err()).contains("no flow ID"));
    let output = setup1.video_output("output", Location::Host, &format()).unwrap();
    let declaration =
        Loop { inputs: vec![input], outputs: vec![output], tables: vec![], assets: vec![], prepare, process: Declared };
    assert!(message(setup1.follow(input, declaration).err()).contains("the processor has"));

    let mut setup2 = setup(&domain);
    setup2.video_input("input", Location::Host, accepts()).unwrap();
    assert!(message(setup2.start(Schedule::constant(0), |_| ()).err()).contains("belongs to no loop"));
    assert!(message(setup(&domain).start(Schedule::constant(0), |_| ()).err()).contains("has no output"));

    let mut tables = setup(&domain);
    assert!(message(tables.table::<Rational>("rates", 1).err()).contains("no default"));
    tables.table::<Row>("rows", 1).unwrap();
    assert!(message(tables.table::<Row>("rows", 1).err()).contains("two tables"));
    assert!(message(tables.start(Schedule::constant(0), |_| ()).err()).contains("the table rows belongs to no loop"));

    let mut assets = setup(&domain);
    let object = |assets: &mut Setup<u8>| assets.asset_object("text", 1, Need::Optional, |_| Ok(()));
    let text = object(&mut assets).unwrap();
    assert!(message(object(&mut assets).err()).contains("two asset slots"));
    let input = assets.video_input("input", Location::Host, accepts()).unwrap();
    let output = assets.video_output("output", Location::Host, &format()).unwrap();
    let declaration = Loop {
        inputs: vec![input],
        outputs: vec![output],
        tables: vec![],
        assets: vec![text.id(), text.id()],
        prepare,
        process: InvertOnCpu,
    };
    assert!(message(assets.follow(input, declaration).err()).contains("the asset slot text is used twice"));
    let mut assets = setup(&domain);
    object(&mut assets).unwrap();
    let error = message(assets.start(Schedule::constant(0), |_| ()).err());
    assert!(error.contains("the asset slot text belongs to no loop"));

    let mut setup3 = setup(&domain);
    let input = setup3.video_input("input", Location::Host, accepts()).unwrap();
    let output = setup3.video_output("output", Location::Host, &format()).unwrap();
    let declaration = || Loop {
        inputs: vec![input],
        outputs: vec![output],
        tables: vec![],
        assets: vec![],
        prepare,
        process: InvertOnCpu,
    };
    setup3.follow(input, declaration()).unwrap();
    assert!(message(setup3.follow(input, declaration()).err()).contains("two loops"));
}

#[test]
fn an_error_of_a_processor_ends_the_loop() {
    struct Fails;
    impl Processor<u8, ()> for Fails {
        fn process(&mut self, _: Info<u8, ()>) -> Result<()> {
            Err(Error::Unsupported("test".into()))
        }
    }
    let domain = Domain::new("error");
    let instance = Instance::open(&domain.0).unwrap();
    let mut writer = FlowSink::create(instance, &definition(INPUT)).unwrap();
    write(&mut writer, 1000, 1);

    let mut setup = setup(&domain);
    let input = setup.video_input("input", Location::Host, Accepts::Only(format())).unwrap();
    let output = setup.video_output("output", Location::Host, &format()).unwrap();
    let declaration = Loop {
        inputs: vec![input],
        outputs: vec![output],
        tables: vec![],
        assets: vec![],
        prepare: |_, _: &u8, _: &_, _: &_| (),
        process: Fails,
    };
    setup.follow(input, declaration).unwrap();
    let (sender, events) = channel();
    let running = setup.start(Schedule::constant(0), move |event| sender.send(event).unwrap()).unwrap();
    running.connect("input", INPUT).unwrap();
    let timeout = Duration::from_secs(2);
    assert_eq!(
        events.recv_timeout(timeout).unwrap(),
        Event::Connected { input: "input".into(), flow_id: INPUT.into() }
    );
    assert_eq!(events.recv_timeout(timeout).unwrap(), Event::Failed { message: "test".into() });
    assert!(running.stop().is_err());
}

/// Adds the first byte of the asset to the bytes of the input.
struct AddAsset(Asset<Raw<u32>>);

impl Processor<u8, ()> for AddAsset {
    fn process(&mut self, info: Info<u8, ()>) -> Result<()> {
        let value = info.assets.get(self.0).expect("the slot is required").data()[0];
        for offset in 0..info.inputs[0].layout.size() {
            unsafe {
                *info.outputs[0].planes[0].add(offset) = (*info.inputs[0].planes[0].add(offset)).wrapping_add(value)
            };
        }
        Ok(())
    }
}

#[test]
fn a_loop_waits_for_its_required_assets() {
    let domain = Domain::new("assets");
    let instance = Instance::open(&domain.0).unwrap();
    let mut writer = FlowSink::create(instance.clone(), &definition(INPUT)).unwrap();
    write(&mut writer, 1000, 1);
    let mut setup = setup(&domain);
    let input = setup.video_input("input", Location::Host, Accepts::Only(format())).unwrap();
    let output = setup.video_output("output", Location::Host, &format()).unwrap();
    let offset = setup.asset::<Row>("offset", Location::Host, 8, Need::Required, |size| (*size).into()).unwrap();
    let declaration = Loop {
        inputs: vec![input],
        outputs: vec![output],
        tables: vec![],
        assets: vec![offset.id()],
        prepare: |_, _: &u8, _: &_, _: &_| (),
        process: AddAsset(offset),
    };
    setup.follow(input, declaration).unwrap();
    let (sender, events) = channel();
    let mut running = setup.start(Schedule::constant(0), move |event| sender.send(event).unwrap()).unwrap();
    let event = || events.recv_timeout(Duration::from_secs(2)).unwrap();
    running.connect("input", INPUT).unwrap();
    assert_eq!(event(), Event::Connected { input: "input".into(), flow_id: INPUT.into() });
    let mut reader = FlowSource::open(instance, OUTPUT).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(reader.check(1000).unwrap(), Availability::Pending);

    let load = |running: &Running<u8>, data: &[u8]| {
        let info = prost_types::Any::from_msg(&Row { value: Some(data.len() as u32) }).unwrap();
        let mut loader = running.load("offset", Sha256::digest(data).into(), data.len() as u64, Some(&info)).unwrap();
        loader.write(data).unwrap();
        loader.finish().unwrap()
    };
    let changed = |version| Event::Asset { slot: "offset".into(), version };
    assert_eq!(running.load("x", [0; 32], 1, None).err().unwrap().path, "slot");
    let asset = load(&running, &[10, 0]);
    assert_eq!(running.pass_asset("offset", asset).unwrap(), 1);
    assert_eq!(event(), changed(1));
    assert_eq!(wait_for(&mut reader, 1000), Availability::Ready);
    assert_eq!(first_byte(&mut reader, 1000), 11);

    let asset = load(&running, &[20]);
    running.pass_asset("offset", asset).unwrap();
    assert_eq!(event(), changed(2));
    running.collect_assets();
    write(&mut writer, 1001, 1);
    assert_eq!(wait_for(&mut reader, 1001), Availability::Ready);
    assert_eq!(first_byte(&mut reader, 1001), 21);

    running.unload("offset").unwrap();
    assert_eq!(event(), changed(3));
    write(&mut writer, 1002, 1);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(reader.check(1002).unwrap(), Availability::Pending);
    let asset = load(&running, &[30]);
    running.pass_asset("offset", asset).unwrap();
    assert_eq!(wait_for(&mut reader, 1002), Availability::Ready);
    assert_eq!(first_byte(&mut reader, 1002), 31);
    assert_eq!(running.stop().unwrap().remove(0).grains, 3);
}
