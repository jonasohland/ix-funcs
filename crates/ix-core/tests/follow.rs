//! Runs a loop on the CPU with a temporary MXL domain.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use ix_core::{
    Availability, Grain, Result, Tick, Validity,
    follow::{End, FollowLoop, Process, Stats},
    mxl::Instance,
    sink::FlowSink,
    source::FlowSource,
    wait::ThreadCounter,
};
use serde_json::{Value, json};

const INPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1a01";
const OUTPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1a02";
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

struct InvertOnCpu;

impl Process for InvertOnCpu {
    fn start(&mut self, _: Tick, input: &Grain, output: &Grain) -> Result<()> {
        for offset in 0..input.size {
            unsafe { *output.data.add(offset) = !*input.data.add(offset) };
        }
        Ok(())
    }

    fn finished(&mut self) -> Result<bool> {
        Ok(true)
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

/// Starts a loop on its own thread. The result is a function that stops it.
fn start_loop(domain: &Domain) -> impl FnOnce() -> Stats {
    let instance = Instance::open(&domain.0).unwrap();
    let source = FlowSource::open(instance.clone(), INPUT).unwrap();
    let sink = FlowSink::create(instance.clone(), &definition(OUTPUT)).unwrap();
    let mut follow = FollowLoop::new(source, sink, InvertOnCpu, {
        let instance = instance.clone();
        move || instance.time()
    });
    let stop = Arc::new(AtomicBool::new(false));
    let thread = std::thread::spawn({
        let stop = stop.clone();
        move || {
            while follow.run_until(&ThreadCounter::default(), &stop).unwrap() == End::InputClosed {
                let source = loop {
                    match FlowSource::open(instance.clone(), INPUT) {
                        Ok(source) => break source,
                        Err(_) => std::thread::sleep(Duration::from_millis(1)),
                    }
                };
                follow.reconnect(source, |_, _| Ok(())).unwrap();
            }
            follow.stats().clone()
        }
    });
    move || {
        stop.store(true, Ordering::Relaxed);
        thread.join().unwrap()
    }
}

#[test]
fn processes_each_grain_and_passes_on_lost_ones() {
    let domain = Domain::new("follow");
    let instance = Instance::open(&domain.0).unwrap();
    let mut writer = FlowSink::create(instance.clone(), &definition(INPUT)).unwrap();
    write(&mut writer, 1000, 0);
    let stop = start_loop(&domain);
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

    let stats = stop();
    assert_eq!((stats.grains, stats.lost, stats.overwritten, stats.dropped), (100, 1, 0, 0));
}

#[test]
fn waits_for_the_counter_of_the_flow() {
    let domain = Domain::new("wait");
    let instance = Instance::open(&domain.0).unwrap();
    let mut writer = FlowSink::create(instance.clone(), &definition(INPUT)).unwrap();
    write(&mut writer, 1000, 0);
    let stop = start_loop(&domain);
    let mut reader = FlowSource::open(instance, OUTPUT).unwrap();

    let mut slowest = Duration::ZERO;
    for index in 1001..=1050 {
        std::thread::sleep(GRAIN_PERIOD);
        let start = Instant::now();
        write(&mut writer, index, 0);
        assert_eq!(wait_for(&mut reader, index), Availability::Ready);
        slowest = slowest.max(start.elapsed());
    }
    stop();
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
    let stop = start_loop(&domain);
    let mut reader = FlowSource::open(instance, OUTPUT).unwrap();
    std::thread::sleep(Duration::from_millis(20));

    write(&mut writer, 1000, 7);
    assert_eq!(wait_for(&mut reader, 1000), Availability::Ready);
    let stats = stop();
    assert_eq!((stats.grains, stats.lost), (1, 0));
}

#[test]
fn continues_after_the_input_was_closed() {
    let domain = Domain::new("reopen");
    let instance = Instance::open(&domain.0).unwrap();
    let mut writer = FlowSink::create(instance.clone(), &definition(INPUT)).unwrap();
    write(&mut writer, 1000, 1);
    let stop = start_loop(&domain);
    let mut reader = FlowSource::open(instance.clone(), OUTPUT).unwrap();
    assert_eq!(wait_for(&mut reader, 1000), Availability::Ready);

    // Removes the flow.
    drop(writer);
    let mut writer = FlowSink::create(instance, &definition(INPUT)).unwrap();
    write(&mut writer, 1005, 2);
    assert_eq!(wait_for(&mut reader, 1005), Availability::Ready);
    assert_eq!(first_byte(&mut reader, 1005), !2);
    assert_eq!(reader.check(1003).unwrap(), Availability::Lost);
    let stats = stop();
    assert_eq!((stats.grains, stats.lost), (2, 0));
}
