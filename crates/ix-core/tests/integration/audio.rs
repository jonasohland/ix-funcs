use std::time::{Duration, Instant};

use ix_core::{
    Availability, Error, Event, Loop, Result, Setup, Tables, Tick,
    audio::{AudioBuffer, AudioSink, AudioSource, to_definition},
    mxl::Instance,
    processor::{Info, Processor},
    source::Source,
    video::{Accepts, Location},
};
use ix_testing::{Domain, wait_for, write};

use crate::common::*;

const CHANNELS: u32 = 2;
const BLOCK_SIZE: u32 = 480;
/// A new input fades in for 5 ms.
const FADE_LENGTH: usize = 240;

/// Exchanges the two channels.
struct Swap;

impl Processor<u8, ()> for Swap {
    fn process(&mut self, info: Info<u8, ()>) -> Result<()> {
        let (input, output) = (info.inputs[0].audio(), info.outputs[0].audio_mut());
        output.channel_mut(0).copy_from_slice(input.channel(1));
        output.channel_mut(1).copy_from_slice(input.channel(0));
        Ok(())
    }
}

fn swap(setup: &mut Setup<u8>, block_size: u32) -> Result<()> {
    let input = setup.audio_input("input", CHANNELS)?;
    let output = setup.audio_output("output", CHANNELS)?;
    let prepare = |_: Tick, _: &u8, _: &Tables, _: &_| ();
    let (inputs, outputs) = (vec![input], vec![output]);
    let declaration = Loop { inputs, outputs, tables: vec![], assets: vec![], prepare, process: Swap };
    setup.follow_blocks(input, block_size, declaration)
}

fn connected(domain: &Domain, block_size: u32) -> Function {
    let mut setup = setup(domain);
    swap(&mut setup, block_size).unwrap();
    let function = Function::new(setup);
    function.connect();
    function
}

/// Each sample has another value, and none is 0.
fn sample(channel: usize, position: u64) -> f32 {
    let value = (position % 100_000 + 1) as f32;
    if channel == 0 { value } else { -value }
}

fn block(index: u64, block_size: u32) -> AudioBuffer {
    let mut block = AudioBuffer::new(CHANNELS, block_size);
    for (channel, samples) in block.channels_mut().enumerate() {
        for (position, value) in (index * u64::from(block_size)..).zip(samples) {
            *value = sample(channel, position);
        }
    }
    block
}

fn write_block(sink: &mut AudioSink, index: u64, block_size: u32) {
    assert!(sink.write(index, &block(index, block_size)).unwrap());
}

fn read_block(source: &mut AudioSource, index: u64, block_size: u32) -> AudioBuffer {
    let mut block = AudioBuffer::new(CHANNELS, block_size);
    assert_eq!(wait_for(source, index), Availability::Ready, "{index}");
    assert_eq!(source.read(index, &mut block).unwrap(), Availability::Ready, "{index}");
    block
}

fn is_silent(block: &AudioBuffer) -> bool {
    block.channels().flatten().all(|sample| *sample == 0.0)
}

fn is_swapped(output: &AudioBuffer, input: &AudioBuffer, from: usize) -> bool {
    output.channel(0)[from..] == input.channel(1)[from..] && output.channel(1)[from..] == input.channel(0)[from..]
}

#[test]
fn processes_each_block() {
    let domain = Domain::new();
    for block_size in [48, BLOCK_SIZE, 2400] {
        let mut writer = domain.create_audio_flow(INPUT, CHANNELS, block_size);
        write_block(&mut writer, 1000, block_size);
        let function = connected(&domain, block_size);
        let mut reader = domain.open_audio_flow(OUTPUT, block_size);
        read_block(&mut reader, 1000, block_size);

        // Several times the length of the ring buffer.
        let last = 1000 + 60_000 / u64::from(block_size);
        for index in 1001..=last {
            write_block(&mut writer, index, block_size);
            let output = read_block(&mut reader, index, block_size);
            if index > 1005 {
                assert!(is_swapped(&output, &block(index, block_size), 0), "{index}");
            }
        }
        let stats = function.stop();
        assert_eq!((stats.grains, stats.lost, stats.dropped), (last - 999, 0, 0));
        assert!(stats.processing().is_some() && stats.latency().is_none());
    }
}

#[test]
fn a_tick_has_the_time_of_the_first_sample() {
    let domain = Domain::new();
    let _writer = domain.create_audio_flow(INPUT, CHANNELS, 48);
    let index = 1_800_000_000_123;
    assert_eq!(domain.open_audio_flow(INPUT, 48).tick(index).time, index * 1_000_000);
    assert_eq!(domain.open_audio_flow(INPUT, 2400).tick(1001).time, 1001 * 50_000_000);
}

#[test]
fn collects_a_block_from_smaller_ones() {
    let domain = Domain::new();
    let mut writer = domain.create_audio_flow(INPUT, CHANNELS, 48);
    let function = connected(&domain, BLOCK_SIZE);
    let mut reader = domain.open_audio_flow(OUTPUT, BLOCK_SIZE);
    // The first block is not complete, and the output begins with the next one.
    for index in 10_005..10_029 {
        write_block(&mut writer, index, 48);
    }
    assert_eq!(wait_for(&mut reader, 1001), Availability::Ready);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(reader.check(1002).unwrap(), Availability::Pending);
    write_block(&mut writer, 10_029, 48);
    let output = read_block(&mut reader, 1002, BLOCK_SIZE);
    assert!(is_swapped(&output, &block(1002, BLOCK_SIZE), 0));
    function.stop();
}

#[test]
fn wakes_up_for_each_small_block() {
    let domain = Domain::new();
    let mut writer = domain.create_audio_flow(INPUT, CHANNELS, 48);
    write_block(&mut writer, 1000, 48);
    let function = connected(&domain, 48);
    let mut reader = domain.open_audio_flow(OUTPUT, 48);
    let mut slowest = Duration::ZERO;
    for index in 1001..=1050 {
        std::thread::sleep(Duration::from_millis(2));
        let start = Instant::now();
        write_block(&mut writer, index, 48);
        read_block(&mut reader, index, 48);
        slowest = slowest.max(start.elapsed());
    }
    function.stop();
    // Without a wake-up, the loop continues after 100 ms.
    assert!(slowest < Duration::from_millis(50), "{slowest:?}");
}

#[test]
fn replaces_lost_blocks_with_silence_and_fades_in() {
    /// The first block after the lost ones.
    const FIRST: u64 = 1013;
    struct Slow;
    impl Processor<u8, ()> for Slow {
        fn process(&mut self, info: Info<u8, ()>) -> Result<()> {
            // The second pause is for the test, which reads the blocks before they are replaced.
            if [1001, FIRST].contains(&info.tick.index) {
                std::thread::sleep(Duration::from_millis(200));
            }
            Swap.process(info)
        }
    }
    let domain = Domain::new();
    let mut writer = domain.create_audio_flow(INPUT, CHANNELS, BLOCK_SIZE);
    write_block(&mut writer, 1000, BLOCK_SIZE);
    let mut setup = setup(&domain);
    let input = setup.audio_input("input", CHANNELS).unwrap();
    let output = setup.audio_output("output", CHANNELS).unwrap();
    let prepare = |_: Tick, _: &u8, _: &Tables, _: &_| ();
    let (inputs, outputs) = (vec![input], vec![output]);
    let declaration = Loop { inputs, outputs, tables: vec![], assets: vec![], prepare, process: Slow };
    setup.follow_blocks(input, BLOCK_SIZE, declaration).unwrap();
    let function = Function::new(setup);
    function.connect();
    let mut reader = domain.open_audio_flow(OUTPUT, BLOCK_SIZE);
    read_block(&mut reader, 1000, BLOCK_SIZE);

    write_block(&mut writer, 1001, BLOCK_SIZE);
    std::thread::sleep(Duration::from_millis(50));
    // Only the last 20 blocks can be read.
    for index in 1002..=1031 {
        write_block(&mut writer, index, BLOCK_SIZE);
    }

    // The processor has a copy of this block, so it is correct although the writer has replaced it.
    assert!(is_swapped(&read_block(&mut reader, 1001, BLOCK_SIZE), &block(1001, BLOCK_SIZE), 0));
    for index in 1002..FIRST {
        assert!(is_silent(&read_block(&mut reader, index, BLOCK_SIZE)), "{index}");
    }
    let (first, input) = (read_block(&mut reader, FIRST, BLOCK_SIZE), block(FIRST, BLOCK_SIZE));
    let middle = FADE_LENGTH / 2;
    assert_eq!((first.channel(0)[0], first.channel(0)[middle]), (0.0, input.channel(1)[middle] / 2.0));
    assert!(is_swapped(&first, &input, FADE_LENGTH));
    for index in FIRST + 1..=1031 {
        assert!(is_swapped(&read_block(&mut reader, index, BLOCK_SIZE), &block(index, BLOCK_SIZE), 0), "{index}");
    }

    let stats = function.stop();
    assert_eq!((stats.lost, stats.grains), (FIRST - 1002, 2 + 1032 - FIRST));
}

#[test]
fn a_new_writer_does_not_expose_old_samples() {
    let domain = Domain::new();
    let mut writer = domain.create_audio_flow(INPUT, CHANNELS, BLOCK_SIZE);
    // The ring buffer is full.
    for index in 1000..1100 {
        write_block(&mut writer, index, BLOCK_SIZE);
    }
    // As after a crash, the flow is not released.
    std::mem::forget(writer);

    let instance = Instance::open(domain.path()).unwrap();
    let definition = to_definition(CHANNELS, INPUT, "test", "Audio");
    let mut writer = AudioSink::create(instance.clone(), &definition, BLOCK_SIZE).unwrap();
    assert_eq!(writer.head(), Some(1099));
    assert!(!writer.write(1099, &block(1099, BLOCK_SIZE)).unwrap());
    write_block(&mut writer, 1105, BLOCK_SIZE);

    let mut reader = AudioSource::open(instance.clone(), INPUT, BLOCK_SIZE).unwrap();
    assert_eq!(read_block(&mut reader, 1099, BLOCK_SIZE), block(1099, BLOCK_SIZE));
    for index in 1100..1105 {
        assert!(is_silent(&read_block(&mut reader, index, BLOCK_SIZE)), "{index}");
    }
    assert_eq!(read_block(&mut reader, 1105, BLOCK_SIZE), block(1105, BLOCK_SIZE));
    drop(reader);

    // The gap is longer than the ring buffer.
    std::mem::forget(writer);
    let instance = Instance::open(domain.path()).unwrap();
    let mut writer = AudioSink::create(instance.clone(), &definition, BLOCK_SIZE).unwrap();
    write_block(&mut writer, 2000, BLOCK_SIZE);
    let mut reader = AudioSource::open(instance, INPUT, BLOCK_SIZE).unwrap();
    let first = 2001 - reader.capacity();
    for index in first..2000 {
        assert!(is_silent(&read_block(&mut reader, index, BLOCK_SIZE)), "{index}");
    }
    assert_eq!(reader.check(first - 1).unwrap(), Availability::Lost);
}

#[test]
fn an_existing_flow_with_another_block_size_continues_after_its_head() {
    let domain = Domain::new();
    let mut writer = domain.create_audio_flow(INPUT, CHANNELS, 48);
    write_block(&mut writer, 10_004, 48);
    std::mem::forget(writer);
    let instance = Instance::open(domain.path()).unwrap();
    let definition = to_definition(CHANNELS, INPUT, "test", "Audio");
    let mut writer = AudioSink::create(instance, &definition, BLOCK_SIZE).unwrap();
    // The block 1000 has samples that are already committed.
    assert_eq!(writer.head(), Some(1000));
    assert!(!writer.write_silence(1000).unwrap());
    assert!(writer.write_silence(1001).unwrap());
}

#[test]
fn continues_after_the_input_was_closed() {
    let domain = Domain::new();
    let mut writer = domain.create_audio_flow(INPUT, CHANNELS, BLOCK_SIZE);
    let function = connected(&domain, BLOCK_SIZE);
    let mut reader = domain.open_audio_flow(OUTPUT, BLOCK_SIZE);
    write_block(&mut writer, 1000, BLOCK_SIZE);
    read_block(&mut reader, 1000, BLOCK_SIZE);

    drop(writer);
    assert_eq!(function.event(), Event::Closed { input: "input".into(), flow_id: INPUT.into() });
    let mut writer = domain.create_audio_flow(INPUT, CHANNELS, BLOCK_SIZE);
    write_block(&mut writer, 1003, BLOCK_SIZE);
    function.running.connect("input", INPUT).unwrap();
    let output = read_block(&mut reader, 1003, BLOCK_SIZE);
    assert_eq!(output.channel(0)[0], 0.0);
    assert!(is_swapped(&output, &block(1003, BLOCK_SIZE), FADE_LENGTH));
    assert!(is_silent(&read_block(&mut reader, 1002, BLOCK_SIZE)));
    assert_eq!(function.stop().grains, 2);
}

#[test]
fn an_input_only_accepts_its_kind_of_flow() {
    let domain = Domain::new();
    let mut video = domain.create_flow(INPUT);
    write(&mut video, 1000, 0);
    let _mono = domain.create_audio_flow(OTHER, 1, BLOCK_SIZE);

    let mut audio = setup(&domain);
    swap(&mut audio, BLOCK_SIZE).unwrap();
    let audio = Function::new(audio);
    assert!(matches!(audio.running.connect("input", INPUT), Err(Error::Format(_))));
    assert!(matches!(audio.running.connect("input", OTHER), Err(Error::Format(_))));
    audio.stop();

    let video = Function::start(&domain);
    assert!(matches!(video.running.connect("input", OTHER), Err(Error::Format(_))));
    video.stop();
}

#[test]
fn rejects_wrong_declarations() {
    let message = |result: Result<()>| match result {
        Err(Error::Setup(message)) => message,
        other => panic!("{other:?}"),
    };
    let domain = Domain::new();
    assert!(message(swap(&mut setup(&domain), 100)).contains("multiple of 48"));
    assert!(message(setup(&domain).audio_input("input", 0).map(drop)).contains("no channels"));

    let declaration = |input, output| Loop {
        inputs: vec![input],
        outputs: vec![output],
        tables: vec![],
        assets: vec![],
        prepare: |_: Tick, _: &u8, _: &Tables, _: &_| (),
        process: Swap,
    };
    let mut video_loop = setup(&domain);
    let input = video_loop.audio_input("input", CHANNELS).unwrap();
    let output = video_loop.audio_output("output", CHANNELS).unwrap();
    assert!(message(video_loop.follow(input, declaration(input, output))).contains("follow_blocks"));

    let mut mixed = setup(&domain);
    let input = mixed.video_input("input", Location::Host, Accepts::Only(format())).unwrap();
    let output = mixed.audio_output("output", CHANNELS).unwrap();
    assert!(message(mixed.follow_blocks(input, BLOCK_SIZE, declaration(input, output))).contains("has no audio"));
}

#[test]
fn a_rejected_second_loop_does_not_change_the_first_one() {
    let domain = Domain::new();
    let mut writer = domain.create_audio_flow(INPUT, CHANNELS, BLOCK_SIZE);
    let mut setup = setup(&domain);
    let input = setup.audio_input("input", CHANNELS).unwrap();
    let output = setup.audio_output("output", CHANNELS).unwrap();
    let mut follow_blocks = |block_size| {
        let prepare = |_: Tick, _: &u8, _: &Tables, _: &_| ();
        let (inputs, outputs) = (vec![input], vec![output]);
        let declaration = Loop { inputs, outputs, tables: vec![], assets: vec![], prepare, process: Swap };
        setup.follow_blocks(input, block_size, declaration)
    };
    follow_blocks(BLOCK_SIZE).unwrap();
    let error = follow_blocks(48).unwrap_err();
    assert!(matches!(&error, Error::Setup(message) if message.contains("belongs to two loops")), "{error:?}");

    let function = Function::new(setup);
    function.connect();
    let mut reader = domain.open_audio_flow(OUTPUT, BLOCK_SIZE);
    write_block(&mut writer, 1000, BLOCK_SIZE);
    assert!(is_swapped(&read_block(&mut reader, 1000, BLOCK_SIZE), &block(1000, BLOCK_SIZE), FADE_LENGTH));
    function.stop();
}
