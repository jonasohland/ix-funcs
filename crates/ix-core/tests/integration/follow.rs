use std::time::{Duration, Instant};

use ix_core::{
    Availability, Error, Event, Result, Schedule,
    processor::{Info, Processor},
    sink::FlowSink,
    source::FlowSource,
};
use serde_json::json;

use crate::common::*;

const MISSING: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1a04";
const GRAIN_PERIOD: Duration = Duration::from_millis(5);

#[test]
fn processes_each_grain_and_passes_on_lost_ones() {
    let domain = Domain::new("follow");
    let instance = domain.open();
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
    let instance = domain.open();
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
    let instance = domain.open();
    let mut writer = FlowSink::create(instance, &definition(INPUT)).unwrap();
    for index in 1000..=1020 {
        write(&mut writer, index, 1);
    }
    // As after a crash, the flow is not released.
    std::mem::forget(writer);

    let instance = domain.open();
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
    let instance = domain.open();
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
    let instance = domain.open();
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
    let instance = domain.open();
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
    let instance = domain.open();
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
    let instance = domain.open();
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
    let instance = domain.open();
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

#[test]
fn an_error_of_a_processor_ends_the_loop() {
    struct Fails;
    impl Processor<u8, ()> for Fails {
        fn process(&mut self, _: Info<u8, ()>) -> Result<()> {
            Err(Error::Unsupported("test".into()))
        }
    }
    let domain = Domain::new("error");
    let instance = domain.open();
    let mut writer = FlowSink::create(instance, &definition(INPUT)).unwrap();
    write(&mut writer, 1000, 1);

    let mut setup = setup(&domain);
    follow(&mut setup, vec![], Fails);
    let function = Function::new(setup);
    function.connect();
    assert_eq!(function.event(), Event::Failed { message: "test".into() });
    assert!(function.running.stop().is_err());
}
