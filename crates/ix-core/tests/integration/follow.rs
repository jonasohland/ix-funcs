use std::time::{Duration, Instant};

use ix_core::{
    Availability, Context, DEFAULT_DEADLINE_OFFSET, Error, Event, Loop, Result, Schedule, Setup, Tables, Tick,
    mxl::Instance,
    processor::{Info, Processor},
    sink::FlowSink,
    source::{FlowSource, Source},
    video::{Accepts, Location},
};
use ix_testing::{Domain, definition, follow, read, wait_for, write};
use serde_json::json;

use crate::common::*;

const MISSING: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1a04";
const GRAIN_PERIOD: Duration = Duration::from_millis(5);

#[test]
fn processes_each_grain_and_passes_on_lost_ones() {
    let domain = Domain::new();
    let mut writer = domain.create_flow(INPUT);
    write(&mut writer, 1000, 0);
    let function = Function::connected(&domain);
    let mut reader = domain.open_flow(OUTPUT);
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
        assert_eq!(read(&mut reader, index), Some(!(index as u8)));
    }

    let stats = function.stop();
    assert_eq!((stats.grains, stats.lost, stats.overwritten, stats.dropped), (100, 1, 0, 0));
}

#[test]
fn waits_for_the_counter_of_the_flow() {
    let domain = Domain::new();
    let mut writer = domain.create_flow(INPUT);
    write(&mut writer, 1000, 0);
    let function = Function::connected(&domain);
    let mut reader = domain.open_flow(OUTPUT);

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
    let domain = Domain::new();
    let mut writer = domain.create_flow(INPUT);
    for index in 1000..=1020 {
        write(&mut writer, index, 1);
    }
    // As after a crash, the flow is not released.
    std::mem::forget(writer);

    let instance = Instance::open(domain.path()).unwrap();
    let mut writer = FlowSink::create(instance.clone(), &definition(INPUT, 50)).unwrap();
    assert!(writer.open(1020).unwrap().is_none());
    write(&mut writer, 1025, 2);

    let mut reader = FlowSource::open(instance, INPUT).unwrap();
    assert_eq!(reader.check(1020).unwrap(), Availability::Ready);
    for index in 1021..1025 {
        assert_eq!(reader.check(index).unwrap(), Availability::Lost, "{index}");
    }
    assert_eq!(read(&mut reader, 1025), Some(2));
}

#[test]
fn starts_with_the_first_grain_of_an_empty_flow() {
    let domain = Domain::new();
    let mut writer = domain.create_flow(INPUT);
    let function = Function::connected(&domain);
    let mut reader = domain.open_flow(OUTPUT);
    std::thread::sleep(Duration::from_millis(20));

    write(&mut writer, 1000, 7);
    assert_eq!(wait_for(&mut reader, 1000), Availability::Ready);
    let stats = function.stop();
    assert_eq!((stats.grains, stats.lost), (1, 0));
}

#[test]
fn continues_after_the_input_was_closed() {
    let domain = Domain::new();
    let mut writer = domain.create_flow(INPUT);
    write(&mut writer, 1000, 1);
    let function = Function::connected(&domain);
    let mut reader = domain.open_flow(OUTPUT);
    assert_eq!(wait_for(&mut reader, 1000), Availability::Ready);

    // Removes the flow.
    drop(writer);
    assert_eq!(function.event(), Event::Closed { input: "input".into(), flow_id: INPUT.into() });
    let mut writer = domain.create_flow(INPUT);
    write(&mut writer, 1005, 2);
    function.running.connect("input", INPUT).unwrap();
    assert_eq!(read(&mut reader, 1005), Some(!2));
    assert_eq!(reader.check(1003).unwrap(), Availability::Lost);
    let stats = function.stop();
    assert_eq!((stats.grains, stats.lost), (2, 0));
}

#[test]
fn a_schedule_takes_effect_at_its_time() {
    let domain = Domain::new();
    let mut writer = domain.create_flow(INPUT);
    write(&mut writer, 1000, 0);
    let mut function = Function::connected(&domain);
    let mut reader = domain.open_flow(OUTPUT);
    assert_eq!(wait_for(&mut reader, 1000), Availability::Ready);

    let time = |index: u64| index * 20_000_000;
    function.running.set_schedule(Schedule::new(vec![(0, 1), (time(1003), 2), (time(1005) + 1, 3)]).unwrap());
    for (index, expected) in [(1001, 0), (1002, 0), (1003, 1), (1004, 1), (1005, 1), (1006, 2)] {
        write(&mut writer, index, 0);
        assert_eq!(read(&mut reader, index), Some(expected), "{index}");
    }

    // The previous set is used until the first time in the new schedule.
    function.running.set_schedule(Schedule::new(vec![(time(1008), 4)]).unwrap());
    for (index, expected) in [(1007, 2), (1008, 3)] {
        write(&mut writer, index, 0);
        assert_eq!(read(&mut reader, index), Some(expected), "{index}");
    }
    function.stop();

    assert!(matches!(Schedule::<u8>::new(vec![]), Err(Error::Setup(_))));
    assert!(matches!(Schedule::new(vec![(2, 0), (1, 0)]), Err(Error::Setup(_))));
}

#[test]
fn an_input_keeps_its_flow_if_a_new_one_is_not_accepted() {
    let domain = Domain::new();
    let mut writer = domain.create_flow(INPUT);
    let _other = domain.create_flow_with_rate(OTHER, 25);
    let function = Function::connected(&domain);

    assert!(matches!(function.running.connect("input", OTHER), Err(Error::Format(_))));
    assert!(matches!(function.running.connect("input", MISSING), Err(Error::Mxl(_))));
    assert!(matches!(function.running.connect("other", INPUT), Err(Error::Setup(_))));

    let mut reader = domain.open_flow(OUTPUT);
    write(&mut writer, 1000, 1);
    assert_eq!(wait_for(&mut reader, 1000), Availability::Ready);
    function.stop();
}

#[test]
fn continues_an_output_flow_without_color_attributes() {
    let domain = Domain::new();
    // Like after a crash of the writer, the flow is not removed.
    std::mem::forget(domain.create_flow(OUTPUT));
    Function::start(&domain).stop();

    let mut other = definition(OTHER, 50);
    std::mem::forget(FlowSink::create(domain.mxl.clone(), &other).unwrap());
    other["transfer_characteristic"] = json!("HLG");
    assert!(matches!(FlowSink::create(domain.mxl.clone(), &other), Err(Error::Unsupported(_))));
}

#[test]
fn changes_and_removes_a_connection() {
    let domain = Domain::new();
    let mut writer = domain.create_flow(INPUT);
    let mut other = domain.create_flow(OTHER);
    write(&mut writer, 1000, 1);
    write(&mut other, 1001, 2);
    let function = Function::connected(&domain);
    let mut reader = domain.open_flow(OUTPUT);
    assert_eq!(wait_for(&mut reader, 1000), Availability::Ready);

    function.running.connect("input", OTHER).unwrap();
    assert_eq!(read(&mut reader, 1001), Some(!2));

    assert_eq!(function.event(), Event::Connected { input: "input".into(), flow_id: OTHER.into() });
    function.running.disconnect("input").unwrap();
    assert_eq!(function.event(), Event::Disconnected { input: "input".into() });
    write(&mut other, 1002, 2);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(reader.check(1002).unwrap(), Availability::Pending);
    assert_eq!(function.stop().grains, 2);
}

#[test]
fn an_open_flow_goes_to_the_input_of_its_request() {
    let domain = Domain::new();
    let _writers = [domain.create_flow(INPUT), domain.create_flow(OTHER)];
    let outputs = vec![("first".into(), OUTPUT.into()), ("second".into(), MISSING.into())];
    let mxl = Instance::open(domain.path()).unwrap();
    let deadline_offset = DEFAULT_DEADLINE_OFFSET;
    let mut setup = Setup::new(Context { mxl, name: "test".into(), gpu: None, outputs, deadline_offset });
    for name in ["first", "second"] {
        let input = setup.video_input(name, Location::Host, Accepts::Only(format())).unwrap();
        let output = setup.video_output(name, Location::Host, &format()).unwrap();
        let prepare = |_: Tick, _: &u8, _: &Tables, _: &_| ();
        let (inputs, outputs) = (vec![input], vec![output]);
        let declaration = Loop { inputs, outputs, tables: vec![], assets: vec![], prepare, process: InvertOnCpu };
        setup.follow(input, declaration).unwrap();
    }
    let function = Function::new(setup);
    let first = function.running.request("first", INPUT).unwrap().open().unwrap();
    let second = function.running.request("second", OTHER).unwrap().open().unwrap();
    function.running.pass(second);
    assert_eq!(function.event(), Event::Connected { input: "second".into(), flow_id: OTHER.into() });
    function.running.pass(first);
    assert_eq!(function.event(), Event::Connected { input: "first".into(), flow_id: INPUT.into() });
    function.running.stop().unwrap();
}

#[test]
fn an_unused_flow_of_a_stopped_instance_releases_all_flows() {
    const FLOW_OF_THIS_TEST: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1a05";
    let is_mapped = || std::fs::read_to_string("/proc/self/maps").unwrap().contains(FLOW_OF_THIS_TEST);
    let domain = Domain::new();
    let writer = domain.create_flow(FLOW_OF_THIS_TEST);
    let _other = domain.create_flow(OTHER);
    let function = Function::start(&domain);
    function.running.connect("input", FLOW_OF_THIS_TEST).unwrap();
    assert_eq!(function.event(), Event::Connected { input: "input".into(), flow_id: FLOW_OF_THIS_TEST.into() });
    let unused = function.running.request("input", OTHER).unwrap().open().unwrap();

    drop(writer);
    assert_eq!(function.event(), Event::Closed { input: "input".into(), flow_id: FLOW_OF_THIS_TEST.into() });
    function.stop();
    assert!(is_mapped());
    unused.release();
    assert!(!is_mapped());
}

#[test]
fn an_error_of_a_processor_ends_the_loop() {
    struct Fails;
    impl Processor<u8, ()> for Fails {
        fn process(&mut self, _: Info<u8, ()>) -> Result<()> {
            Err(Error::Unsupported("test".into()))
        }
    }
    let domain = Domain::new();
    let mut writer = domain.create_flow(INPUT);
    write(&mut writer, 1000, 1);

    let mut setup = setup(&domain);
    follow(&mut setup, &format(), vec![], vec![], Fails).unwrap();
    let function = Function::new(setup);
    function.connect();
    assert_eq!(function.event(), Event::Failed { message: "test".into() });
    assert!(function.running.stop().is_err());
}
