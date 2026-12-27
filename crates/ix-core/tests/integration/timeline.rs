use std::{
    sync::mpsc::{Receiver, Sender, channel},
    thread::sleep,
    time::{Duration, Instant},
};

use ix_core::{
    Assets, Availability, Error, Event, Inputs, Loop, Result, Select, Tables, Tick, Validity,
    processor::{Info, InputState, Processor},
    sink::FlowSink,
    source::Source,
    video::{self, Accepts, Location, VideoColor, VideoFormat},
};
use ix_proto::v1::native::{
    IX_COLORSPACE_BT709, IX_COLORSPACE_BT2020, IX_COLORSPACE_BT2100, IX_RANGE_FULL, IX_RANGE_NARROW, IX_TRANSFER_HLG,
    IX_TRANSFER_PQ, IX_TRANSFER_SDR,
};
use ix_testing::{Domain, wait_for, write};

use crate::common::*;

const PERIOD: u64 = 20_000_000;
const MAX_REPEATS: u32 = 3;
const REPLACEMENT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1a04";
/// The value of the parameter with which the loop skips the second input.
const SKIP_SECOND: u8 = 1;
/// The value of the parameter with which the processor needs more time than the deadline.
const SLOW: u8 = 2;

/// What the processor got for a tick. The frames have their first two bytes.
#[derive(Debug)]
struct Seen {
    index: u64,
    states: [InputState; 2],
    frames: [[u8; 2]; 2],
    colors: [VideoColor; 2],
    output_color: VideoColor,
    ages: [i64; 2],
    phases: [f32; 2],
    /// TAI time at which the processor was called, relative to the tick.
    delay: Duration,
}

struct Observe {
    seen: Sender<Seen>,
    domain: std::sync::Arc<ix_core::mxl::Instance>,
}

impl Processor<u8, ()> for Observe {
    fn process(&mut self, info: Info<u8, ()>) -> Result<()> {
        let first_bytes = |input: usize| {
            let data = info.inputs[input].video().planes[0];
            unsafe { [*data, *data.add(1)] }
        };
        let delay = self.domain.time().checked_sub(info.tick.time).expect("a tick does not run before its time");
        let status = |input: usize| info.input_statuses[input];
        let output = info.outputs[0].video();
        unsafe { output.planes[0].write_bytes(first_bytes(0)[0], output.layout.size()) };
        let seen = Seen {
            index: info.tick.index,
            states: [0, 1].map(|input| status(input).state),
            frames: [0, 1].map(first_bytes),
            colors: [0, 1].map(|input: usize| info.inputs[input].video().color),
            output_color: output.color,
            ages: [0, 1].map(|input| status(input).age),
            phases: [0, 1].map(|input| status(input).phase),
            delay: Duration::from_nanos(delay),
        };
        // The test does not read everything.
        let _ = self.seen.send(seen);
        if *info.params == SLOW {
            sleep(Duration::from_millis(150));
        }
        Ok(())
    }
}

/// A function with the inputs `first` and `second`.
struct Mixer {
    domain: Domain,
    function: Function,
    seen: Receiver<Seen>,
}

/// The bytes 0 and 1 of a black frame with narrow range, which has Cb = 512 and Y = 64.
const BLACK: [u8; 2] = [0, 2];

impl Mixer {
    fn start(accepts: Accepts, offset: Duration) -> Self {
        Self::start_with(accepts, Select::At, offset)
    }

    /// Both inputs accept each rate and use the newest grain.
    fn start_latest() -> Self {
        Self::start_with(any_rate(), Select::Latest, LONG)
    }

    fn start_with(accepts: Accepts, select: Select, offset: Duration) -> Self {
        Self::start_loop(accepts, select, offset, false)
    }

    fn start_adaptive(max_offset: Duration) -> Self {
        Self::start_loop(only(), Select::At, max_offset, true)
    }

    fn start_loop(accepts: Accepts, select: Select, offset: Duration, is_adaptive: bool) -> Self {
        let domain = Domain::new();
        let mut setup = setup(&domain);
        let [first, second] = ["first", "second"]
            .map(|name| setup.video_input_with(name, Location::Host, accepts.clone(), select).unwrap());
        let output = setup.video_output("output", Location::Host, &format()).unwrap();
        let (sender, seen) = channel();
        let prepare = move |_: Tick, params: &u8, _: &Tables, _: &Assets, inputs: &mut Inputs| {
            if *params == SKIP_SECOND {
                inputs.skip(second);
            }
        };
        let process = Observe { seen: sender, domain: domain.mxl.clone() };
        let (inputs, outputs) = (vec![first, second], vec![output]);
        let declaration = Loop { inputs, outputs, tables: vec![], assets: vec![], prepare, process };
        if is_adaptive {
            setup.adaptive(format().rate, MAX_REPEATS, declaration).unwrap();
        } else {
            setup.timeline(format().rate, MAX_REPEATS, declaration).unwrap();
        }
        let function = Function::new(setup);
        function.running.set_deadline_offset(offset);
        Self { domain, function, seen }
    }

    fn connect(&self, input: &str, flow_id: &str) {
        self.function.running.connect(input, flow_id).unwrap();
        assert_eq!(self.function.event(), Event::Connected { input: input.into(), flow_id: flow_id.into() });
    }

    fn set_params(&mut self, params: u8) {
        self.function.running.set_schedule(ix_core::Schedule::constant(params));
    }

    /// The index of the current time.
    fn now(&self) -> u64 {
        self.domain.mxl.time() / PERIOD
    }

    fn wait_until(&self, index: u64) {
        sleep(Duration::from_nanos((index * PERIOD).saturating_sub(self.domain.mxl.time())));
    }

    fn seen_at(&self, index: u64) -> Seen {
        self.seen_when(|seen| seen.index >= index)
    }

    /// The first tick that begins after this call.
    fn seen_next(&self) -> Seen {
        self.seen_at(self.now() + 1)
    }

    fn seen_when(&self, matches: impl Fn(&Seen) -> bool) -> Seen {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < deadline, "no tick has the expected state");
            let seen = self.seen.recv_timeout(Duration::from_secs(2)).expect("the loop has ticks");
            if matches(&seen) {
                return seen;
            }
        }
    }
}

fn only() -> Accepts {
    Accepts::Only(format())
}

fn any_rate() -> Accepts {
    let VideoFormat { pixel, width, height, .. } = format();
    Accepts::UpTo { pixels: vec![pixel], width, height }
}

const SDR: VideoColor =
    VideoColor { colorspace: IX_COLORSPACE_BT709, transfer: IX_TRANSFER_SDR, range: IX_RANGE_NARROW };
const HLG: VideoColor =
    VideoColor { colorspace: IX_COLORSPACE_BT2100, transfer: IX_TRANSFER_HLG, range: IX_RANGE_NARROW };
const PQ: VideoColor = VideoColor { colorspace: IX_COLORSPACE_BT2020, transfer: IX_TRANSFER_PQ, range: IX_RANGE_FULL };

fn with_color(color: VideoColor) -> VideoFormat {
    let VideoColor { colorspace, transfer, range } = color;
    VideoFormat { colorspace, transfer, range, ..format() }
}

fn create_flow_with_color(domain: &Domain, id: &str, color: VideoColor) -> FlowSink {
    let definition = video::to_definition(&with_color(color), id, "test", "source");
    FlowSink::create(domain.mxl.clone(), &definition).unwrap()
}

const LONG: Duration = Duration::from_secs(1);

#[test]
fn waits_for_the_same_index_of_all_inputs() {
    let mixer = Mixer::start(only(), LONG);
    let [mut first, mut second] = [INPUT, OTHER].map(|id| mixer.domain.create_flow(id));
    let start = mixer.now() + 5;
    // Without a grain, the loop would wait for the complete offset.
    write(&mut first, start - 1, 0);
    write(&mut second, start - 1, 0);
    mixer.connect("first", INPUT);
    mixer.connect("second", OTHER);
    let mut output = mixer.domain.open_flow(OUTPUT);

    for index in start..start + 10 {
        mixer.wait_until(index);
        let value = index as u8;
        write(&mut first, index, value);
        sleep(Duration::from_millis(5));
        assert_eq!(output.check(index).unwrap(), Availability::Pending);
        write(&mut second, index, !value);

        let seen = mixer.seen_at(index);
        assert_eq!((seen.index, seen.states), (index, [InputState::Live; 2]));
        assert_eq!((seen.frames, seen.ages), ([[value; 2], [!value; 2]], [0, 0]));
        assert!(seen.delay < Duration::from_millis(100), "{seen:?}");
        assert_eq!(wait_for(&mut output, index), Availability::Ready);
    }
    let stats = mixer.function.stop();
    assert_eq!((stats.skipped, stats.overwritten), (0, 0));
}

#[test]
fn repeats_the_last_grain_after_the_deadline_and_then_uses_black() {
    let offset = Duration::from_millis(40);
    let mixer = Mixer::start(only(), offset);
    let [mut first, mut second] = [INPUT, OTHER].map(|id| mixer.domain.create_flow(id));
    let last = mixer.now() + 5;
    for index in last - 5..=last {
        write(&mut second, index, 7);
    }
    write(&mut first, last - 5, 1);
    mixer.connect("first", INPUT);
    mixer.connect("second", OTHER);
    for index in last..last + 8 {
        mixer.wait_until(index);
        write(&mut first, index, 1);
    }

    assert_eq!(mixer.seen_at(last).states, [InputState::Live; 2]);
    for repeats in 1..=u64::from(MAX_REPEATS) {
        let seen = mixer.seen_at(last + repeats);
        assert_eq!((seen.index, seen.states), (last + repeats, [InputState::Live, InputState::Repeated]));
        assert_eq!((seen.frames[1], seen.ages[1]), ([7; 2], (repeats * PERIOD) as i64));
        assert!(seen.delay >= offset, "{seen:?}");
    }
    let seen = mixer.seen_at(last + 4);
    assert_eq!((seen.states[1], seen.frames[1]), (InputState::Replaced, BLACK));
    assert_eq!(seen.frames[0], [1; 2]);
    assert!(mixer.function.stop().replaced >= 4);
}

#[test]
fn repeats_a_grain_that_the_writer_has_overwritten() {
    let mixer = Mixer::start(only(), LONG);
    let [mut first, mut second] = [INPUT, OTHER].map(|id| mixer.domain.create_flow(id));
    let lost = mixer.now() + 5;
    for writer in [&mut first, &mut second] {
        write(writer, lost - 1, 3);
    }
    mixer.connect("first", INPUT);
    mixer.connect("second", OTHER);
    assert_eq!(mixer.seen_at(lost - 1).states, [InputState::Live; 2]);

    // The ring buffer has less than 100 grains, so the last good one is not in it anymore.
    write(&mut first, lost, 3);
    write(&mut second, lost + 100, 9);
    let seen = mixer.seen_at(lost);
    assert_eq!((seen.index, seen.states[1]), (lost, InputState::Replaced));
    mixer.function.stop();
}

#[test]
fn does_not_wait_for_a_skipped_input_and_opens_it_again() {
    let mut mixer = Mixer::start(only(), LONG);
    let mut first = mixer.domain.create_flow(INPUT);
    let second = mixer.domain.create_flow(OTHER);
    let start = mixer.now() + 3;
    write(&mut first, start - 1, 0);
    mixer.set_params(SKIP_SECOND);
    mixer.connect("first", INPUT);
    mixer.connect("second", OTHER);
    for index in start..start + 5 {
        mixer.wait_until(index);
        write(&mut first, index, 4);
    }
    let seen = mixer.seen_when(|seen| seen.states[0] == InputState::Live);
    assert_eq!((seen.states[1], seen.frames[1]), (InputState::Skipped, BLACK));
    assert!(seen.delay < Duration::from_millis(500), "{seen:?}");

    drop(second);
    assert_eq!(mixer.function.event(), Event::Closed { input: "second".into(), flow_id: OTHER.into() });
    let _second = mixer.domain.create_flow(OTHER);
    mixer.connect("second", OTHER);
    mixer.function.stop();
}

#[test]
fn has_ticks_without_flows_and_repeats_after_a_flow_was_closed() {
    let mixer = Mixer::start(only(), LONG);
    let seen = mixer.seen_at(0);
    assert_eq!((seen.states, seen.frames), ([InputState::Unconnected; 2], [BLACK; 2]));
    assert!(seen.delay < Duration::from_millis(500), "{seen:?}");

    let mut first = mixer.domain.create_flow(INPUT);
    let last = mixer.now() + 3;
    write(&mut first, last - 1, 0);
    mixer.connect("first", INPUT);
    mixer.wait_until(last);
    write(&mut first, last, 5);
    let seen = mixer.seen_at(last);
    assert_eq!((seen.index, seen.states), (last, [InputState::Live, InputState::Unconnected]));

    drop(first);
    let seen = mixer.seen_at(last + 1);
    assert_eq!((seen.index, seen.states[0], seen.frames[0]), (last + 1, InputState::Repeated, [5; 2]));
    let seen = mixer.seen_when(|seen| seen.states[0] != InputState::Repeated);
    assert_eq!((seen.index, seen.states[0]), (last + 1 + u64::from(MAX_REPEATS), InputState::Unconnected));
    mixer.function.stop();
}

#[test]
fn a_disconnected_input_is_black_at_once() {
    let mixer = Mixer::start(only(), Duration::from_millis(1));
    let mut first = mixer.domain.create_flow(INPUT);
    mixer.connect("first", INPUT);
    let index = mixer.now() + 2;
    write(&mut first, index, 5);
    assert_eq!(mixer.seen_at(index).states[0], InputState::Live);
    mixer.function.running.disconnect("first").unwrap();
    assert_eq!(mixer.function.event(), Event::Disconnected { input: "first".into() });
    assert_eq!(mixer.seen_when(|seen| seen.states[0] != InputState::Repeated).states[0], InputState::Unconnected);
    mixer.function.stop();
}

#[test]
fn uses_each_grain_of_a_slower_flow_twice() {
    let mixer = Mixer::start(any_rate(), LONG);
    let mut slow = mixer.domain.create_flow_with_rate(INPUT, 25);
    let mut fast = mixer.domain.create_flow(OTHER);
    let start = (mixer.now() / 2 + 3) * 2;
    write(&mut slow, start / 2 - 1, 0);
    write(&mut fast, start - 1, 0);
    mixer.connect("first", INPUT);
    mixer.connect("second", OTHER);
    for index in start..start + 6 {
        mixer.wait_until(index);
        if index % 2 == 0 {
            write(&mut slow, index / 2, (index / 2) as u8);
        }
        write(&mut fast, index, 0);
        let seen = mixer.seen_at(index);
        assert_eq!((seen.index, seen.states), (index, [InputState::Live; 2]));
        assert_eq!(seen.frames[0], [(index / 2) as u8; 2]);
        let odd = index % 2;
        assert_eq!((seen.phases[0], seen.ages[0]), (odd as f32 / 2.0, (odd * PERIOD) as i64));
    }
    mixer.function.stop();
}

#[test]
fn two_inputs_can_have_the_same_flow() {
    let mixer = Mixer::start(only(), LONG);
    let connect = |writer: &mut FlowSink, value: u8| {
        mixer.connect("first", INPUT);
        mixer.connect("second", INPUT);
        let index = mixer.now() + 2;
        write(writer, index, value);
        let seen = mixer.seen_at(index);
        assert_eq!((seen.states, seen.frames), ([InputState::Live; 2], [[value; 2]; 2]));
    };
    let mut writer = mixer.domain.create_flow(INPUT);
    connect(&mut writer, 1);
    drop(writer);
    for _ in 0..2 {
        assert!(matches!(mixer.function.event(), Event::Closed { .. }));
    }
    mixer.function.running.old_flows().iter().for_each(ix_core::OldFlows::release);
    connect(&mut mixer.domain.create_flow(INPUT), 2);
    mixer.function.stop();
}

#[test]
fn skips_ticks_whose_deadline_has_passed() {
    let mut mixer = Mixer::start(only(), Duration::from_millis(50));
    let mut output = mixer.domain.open_flow(OUTPUT);
    mixer.set_params(SLOW);
    let before = mixer.seen_when(|seen| seen.delay > Duration::from_millis(40)).index;
    let after = mixer.seen_at(before + 1);
    assert!(after.index > before + 4, "{after:?}");
    assert!(after.delay < Duration::from_millis(80), "{after:?}");
    assert_eq!(wait_for(&mut output, before + 1), Availability::Lost);
    assert!(mixer.function.stop().skipped >= 4);
}

#[test]
fn only_a_timeline_has_several_inputs() {
    let domain = Domain::new();
    let mut setup = setup(&domain);
    let inputs = ["first", "second"].map(|name| setup.video_input(name, Location::Host, only()).unwrap());
    let output = setup.video_output("output", Location::Host, &format()).unwrap();
    let prepare = |_: Tick, _: &u8, _: &Tables, _: &Assets| ();
    let (inputs, outputs) = (inputs.to_vec(), vec![output]);
    let followed = inputs[0];
    let declaration = Loop { inputs, outputs, tables: vec![], assets: vec![], prepare, process: InvertOnCpu };
    assert!(matches!(setup.follow(followed, declaration), Err(Error::Unsupported(_))));
}

#[test]
fn latest_does_not_wait_and_keeps_the_grain_of_a_stopped_source() {
    let mixer = Mixer::start_latest();
    let [mut first, mut second] = [INPUT, OTHER].map(|id| mixer.domain.create_flow(id));
    let last = mixer.now();
    write(&mut first, last, 1);
    write(&mut second, last, 2);
    mixer.connect("first", INPUT);
    mixer.connect("second", OTHER);
    let start = mixer.now() + 1;
    for index in start..start + 5 * u64::from(MAX_REPEATS) {
        let seen = mixer.seen_at(index);
        assert_eq!((seen.index, seen.states, seen.frames), (index, [InputState::Live; 2], [[1; 2], [2; 2]]));
        assert_eq!((seen.ages, seen.phases), ([((index - last) * PERIOD) as i64; 2], [0.0; 2]));
        assert!(seen.delay < Duration::from_millis(100), "{seen:?}");
    }
    let stats = mixer.function.stop();
    assert_eq!((stats.replaced, stats.skipped, stats.overwritten), (0, 0, 0));
    let (_, longest) = stats.latency().unwrap();
    assert!(longest < 200e3, "{longest} us");
}

#[test]
fn latest_uses_the_newest_grain_of_slower_and_faster_flows() {
    let mixer = Mixer::start_latest();
    let mut slow = mixer.domain.create_flow_with_rate(INPUT, 25);
    let mut fast = mixer.domain.create_flow_with_rate(OTHER, 100);
    let now = mixer.now();
    // The last ones are after the time of the tick.
    let slow_indexes = [now / 2 - 1, now / 2, now / 2 + 10];
    let fast_indexes = [now * 2 - 3, now * 2, now * 2 + 50];
    write(&mut slow, slow_indexes[0] - 1, 0);
    write(&mut fast, fast_indexes[0] - 1, 0);
    mixer.connect("first", INPUT);
    mixer.connect("second", OTHER);
    for (slow_index, fast_index) in slow_indexes.into_iter().zip(fast_indexes) {
        write(&mut slow, slow_index, slow_index as u8);
        write(&mut fast, fast_index, fast_index as u8);
        let first = mixer.seen_next();
        for seen in [mixer.seen_at(first.index + 1), first] {
            assert_eq!(seen.states, [InputState::Live; 2]);
            assert_eq!(seen.frames, [[slow_index as u8; 2], [fast_index as u8; 2]]);
            let times = [slow_index * PERIOD * 2, fast_index * PERIOD / 2];
            assert_eq!(seen.ages, times.map(|time| (seen.index * PERIOD) as i64 - time as i64));
        }
    }
    assert_eq!(mixer.function.stop().replaced, 0);
}

#[test]
fn latest_uses_the_newest_good_grain() {
    let mixer = Mixer::start_latest();
    let mut first = mixer.domain.create_flow(INPUT);
    let good = mixer.now();
    write(&mut first, good - 1, 4);
    write(&mut first, good, 5);
    mixer.connect("first", INPUT);

    first.open(good + 1).unwrap().unwrap();
    let seen = mixer.seen_next();
    assert_eq!((seen.states[0], seen.frames[0]), (InputState::Live, [5; 2]));

    let check_repeated = || {
        let seen = mixer.seen_next();
        assert_eq!((seen.states[0], seen.frames[0]), (InputState::Repeated, [5; 2]));
        assert_eq!(seen.ages[0], ((seen.index - good) * PERIOD) as i64);
    };
    first.commit(Validity::Invalid).unwrap();
    check_repeated();
    // The ring buffer has less than 100 grains, so the good one is not in it anymore.
    first.open(good + 100).unwrap().unwrap();
    first.commit(Validity::Invalid).unwrap();
    check_repeated();

    write(&mut first, good + 101, 6);
    let seen = mixer.seen_next();
    assert_eq!((seen.states[0], seen.frames[0]), (InputState::Live, [6; 2]));
    assert!(mixer.function.stop().replaced >= 2);
}

#[test]
fn latest_keeps_a_grain_that_a_stopped_source_overwrites_later() {
    let mixer = Mixer::start_latest();
    let mut first = mixer.domain.create_flow(INPUT);
    let good = mixer.now();
    write(&mut first, good, 5);
    mixer.connect("first", INPUT);
    assert_eq!(mixer.seen_at(good + 15).states[0], InputState::Live);
    first.open(good + 100).unwrap().unwrap();
    first.commit(Validity::Invalid).unwrap();
    let seen = mixer.seen_next();
    assert_eq!((seen.states[0], seen.frames[0]), (InputState::Repeated, [5; 2]));
    assert_eq!(mixer.function.stop().overwritten, 0);
}

#[test]
fn latest_keeps_the_last_grain_until_the_input_is_disconnected() {
    let mixer = Mixer::start_latest();
    let check = |state: InputState, value: u8, index: u64| {
        let seen = mixer.seen_next();
        assert_eq!((seen.states[0], seen.frames[0]), (state, [value; 2]));
        assert_eq!(seen.ages[0], ((seen.index - index) * PERIOD) as i64);
    };
    let mut first = mixer.domain.create_flow(INPUT);
    let last = mixer.now();
    write(&mut first, last - 1, 4);
    mixer.connect("first", INPUT);
    check(InputState::Live, 4, last - 1);
    write(&mut first, last, 5);
    drop(first);
    assert_eq!(mixer.function.event(), Event::Closed { input: "first".into(), flow_id: INPUT.into() });
    check(InputState::Repeated, 5, last);
    mixer.seen_at(mixer.now() + 3 * u64::from(MAX_REPEATS));
    check(InputState::Repeated, 5, last);

    let mut first = mixer.domain.create_flow(INPUT);
    mixer.connect("first", INPUT);
    check(InputState::Repeated, 5, last);
    let last = mixer.now();
    write(&mut first, last, 6);
    check(InputState::Live, 6, last);

    let mut other = mixer.domain.create_flow(OTHER);
    mixer.connect("first", OTHER);
    check(InputState::Repeated, 6, last);
    let last = mixer.now();
    write(&mut other, last, 7);
    check(InputState::Live, 7, last);

    drop(other);
    assert_eq!(mixer.function.event(), Event::Closed { input: "first".into(), flow_id: OTHER.into() });
    check(InputState::Repeated, 7, last);
    mixer.function.running.disconnect("first").unwrap();
    assert_eq!(mixer.function.event(), Event::Disconnected { input: "first".into() });
    let seen = mixer.seen_next();
    assert_eq!((seen.states[0], seen.frames[0], seen.ages[0]), (InputState::Unconnected, BLACK, 0));
    mixer.function.stop();
}

#[test]
fn latest_opens_the_flow_of_a_skipped_input_again() {
    let mut mixer = Mixer::start_latest();
    mixer.set_params(SKIP_SECOND);
    let mut second = mixer.domain.create_flow(OTHER);
    write(&mut second, mixer.now(), 1);
    mixer.connect("second", OTHER);
    let seen = mixer.seen_next();
    assert_eq!((seen.states[1], seen.frames[1]), (InputState::Skipped, BLACK));
    drop(second);
    assert_eq!(mixer.function.event(), Event::Closed { input: "second".into(), flow_id: OTHER.into() });

    let mut second = mixer.domain.create_flow(OTHER);
    write(&mut second, mixer.now(), 2);
    mixer.connect("second", OTHER);
    mixer.set_params(0);
    let seen = mixer.seen_when(|seen| seen.states[1] != InputState::Skipped);
    assert_eq!((seen.states[1], seen.frames[1]), (InputState::Live, [2; 2]));
    mixer.function.stop();
}

#[test]
fn a_frame_has_the_color_of_its_flow() {
    for select in [Select::At, Select::Latest] {
        let mixer = Mixer::start_with(any_rate(), select, LONG);
        let mut first = create_flow_with_color(&mixer.domain, INPUT, HLG);
        let mut second = create_flow_with_color(&mixer.domain, OTHER, PQ);
        let index = mixer.now() + 5;
        for writer in [&mut first, &mut second] {
            write(writer, index - 1, 0);
        }
        mixer.connect("first", INPUT);
        mixer.connect("second", OTHER);
        mixer.wait_until(index);
        write(&mut first, index, 1);
        write(&mut second, index, 2);
        let seen = mixer.seen_when(|seen| seen.frames == [[1; 2], [2; 2]]);
        assert_eq!((seen.states, seen.colors), ([InputState::Live; 2], [HLG, PQ]));
        assert_eq!(seen.output_color, SDR);
        mixer.function.stop();
    }
}

#[test]
fn a_kept_frame_has_the_color_of_its_earlier_flow() {
    let mixer = Mixer::start_latest();
    let mut hlg = create_flow_with_color(&mixer.domain, INPUT, HLG);
    let mut pq = create_flow_with_color(&mixer.domain, OTHER, PQ);
    let check = |state: InputState, value: u8, color: VideoColor| {
        let seen = mixer.seen_next();
        assert_eq!((seen.states[0], seen.frames[0], seen.colors[0]), (state, [value; 2], color));
    };
    write(&mut hlg, mixer.now(), 1);
    mixer.connect("first", INPUT);
    check(InputState::Live, 1, HLG);
    mixer.connect("first", OTHER);
    check(InputState::Repeated, 1, HLG);
    write(&mut pq, mixer.now(), 2);
    check(InputState::Live, 2, PQ);
    mixer.function.running.disconnect("first").unwrap();
    assert_eq!(mixer.function.event(), Event::Disconnected { input: "first".into() });
    let seen = mixer.seen_next();
    assert_eq!((seen.states[0], seen.frames[0], seen.colors[0]), (InputState::Unconnected, BLACK, SDR));
    mixer.function.stop();
}

#[test]
fn a_black_frame_has_the_color_of_the_accepted_format() {
    for accepts in [Accepts::Only(with_color(PQ)), Accepts::Within(with_color(PQ))] {
        let mixer = Mixer::start(accepts, LONG);
        let seen = mixer.seen_at(0);
        assert_eq!((seen.states, seen.colors), ([InputState::Unconnected; 2], [PQ; 2]));
        mixer.function.stop();
    }
}

/// Writes the grains of both inputs of an adaptive loop, each with its own lateness. An index whose entry in
/// `lateness` is empty is not written.
fn write_late(
    mixer: &Mixer,
    writers: &mut [FlowSink; 2],
    indexes: std::ops::Range<u64>,
    lateness: [Option<Duration>; 2],
) {
    let mut grains: Vec<_> = indexes
        .flat_map(|index| [0, 1].map(|input| (input, index)))
        .filter_map(|(input, index)| Some((index * PERIOD + lateness[input]?.as_nanos() as u64, input, index)))
        .collect();
    grains.sort();
    for (time, input, index) in grains {
        sleep(Duration::from_nanos(time.saturating_sub(mixer.domain.mxl.time())));
        write(&mut writers[input], index, index as u8);
    }
}

const fn milliseconds(count: u64) -> Duration {
    Duration::from_millis(count)
}

#[test]
fn an_adaptive_loop_waits_for_the_same_index_of_a_late_input() {
    let mixer = Mixer::start_adaptive(milliseconds(100));
    let mut writers = [INPUT, OTHER].map(|id| mixer.domain.create_flow(id));
    let start = mixer.now() + 5;
    for writer in &mut writers {
        write(writer, start - 1, 0);
    }
    mixer.connect("first", INPUT);
    mixer.connect("second", OTHER);
    write_late(&mixer, &mut writers, start..start + 30, [Some(milliseconds(1)), Some(milliseconds(50))]);
    for index in start + 10..start + 28 {
        let seen = mixer.seen_at(index);
        assert_eq!((seen.index, seen.states), (index, [InputState::Live; 2]));
        assert_eq!(seen.frames, [[index as u8; 2]; 2]);
        assert!((milliseconds(50)..milliseconds(75)).contains(&seen.delay), "{seen:?}");
    }
    let stats = mixer.function.stop();
    assert_eq!((stats.skipped, stats.overwritten), (0, 0));
}

#[test]
fn an_adaptive_loop_does_not_wait_for_a_stopped_input() {
    let mixer = Mixer::start_adaptive(milliseconds(100));
    let mut writers = [INPUT, OTHER].map(|id| mixer.domain.create_flow(id));
    let start = mixer.now() + 5;
    for writer in &mut writers {
        write(writer, start - 1, 0);
    }
    mixer.connect("first", INPUT);
    mixer.connect("second", OTHER);
    let on_time = Some(milliseconds(1));
    write_late(&mixer, &mut writers, start..start + 10, [on_time; 2]);
    assert_eq!(mixer.seen_at(start + 8).states, [InputState::Live; 2]);

    write_late(&mixer, &mut writers, start + 10..start + 40, [on_time, None]);
    assert_eq!(mixer.function.event(), Event::Late { input: "second".into() });
    let seen = mixer.seen_at(start + 30);
    assert_eq!((seen.index, seen.states), (start + 30, [InputState::Live, InputState::Replaced]));
    assert!(seen.delay < milliseconds(20), "{seen:?}");

    write_late(&mixer, &mut writers, start + 40..start + 60, [on_time; 2]);
    assert_eq!(mixer.function.event(), Event::OnTime { input: "second".into() });
    let seen = mixer.seen_at(start + 50);
    assert_eq!((seen.index, seen.states), (start + 50, [InputState::Live; 2]));
    assert_eq!(mixer.function.stop().skipped, 0);
}

#[test]
fn an_adaptive_loop_does_not_use_the_lateness_of_an_earlier_flow() {
    let mixer = Mixer::start_adaptive(milliseconds(100));
    let mut writers = [INPUT, OTHER].map(|id| mixer.domain.create_flow(id));
    let start = mixer.now() + 5;
    for writer in &mut writers {
        write(writer, start - 1, 0);
    }
    mixer.connect("first", INPUT);
    mixer.connect("second", OTHER);
    let on_time = Some(milliseconds(1));
    write_late(&mixer, &mut writers, start..start + 15, [on_time, None]);
    assert_eq!(mixer.function.event(), Event::Late { input: "second".into() });

    writers[1] = mixer.domain.create_flow(REPLACEMENT);
    let start = mixer.now() + 1;
    write(&mut writers[1], start - 1, 0);
    mixer.connect("second", REPLACEMENT);
    write_late(&mixer, &mut writers, start..start + 10, [on_time; 2]);
    assert_eq!(mixer.seen_at(start + 8).states, [InputState::Live; 2]);
    mixer.function.running.disconnect("second").unwrap();
    assert_eq!(mixer.function.event(), Event::Disconnected { input: "second".into() });
    mixer.function.stop();
}

#[test]
fn an_adaptive_loop_repeats_older_grains_of_an_input_above_the_maximum() {
    let mixer = Mixer::start_adaptive(milliseconds(30));
    let mut writers = [INPUT, OTHER].map(|id| mixer.domain.create_flow(id));
    let start = mixer.now() + 5;
    for writer in &mut writers {
        write(writer, start - 1, 0);
    }
    mixer.connect("first", INPUT);
    mixer.connect("second", OTHER);
    write_late(&mixer, &mut writers, start..start + 40, [Some(milliseconds(1)), Some(milliseconds(55))]);
    assert_eq!(mixer.function.event(), Event::Late { input: "second".into() });
    let seen: Vec<_> = (start + 20..start + 38).map(|index| mixer.seen_at(index)).collect();
    let on_time = seen.iter().filter(|seen| seen.delay < milliseconds(20)).count();
    assert!(on_time >= seen.len() - 3, "{seen:?}");
    for seen in seen {
        assert_eq!(seen.states, [InputState::Live, InputState::Repeated]);
        let age = seen.ages[1] as u64;
        assert!((1..=u64::from(MAX_REPEATS)).contains(&(age / PERIOD)), "{seen:?}");
        assert_eq!(seen.frames, [[seen.index as u8; 2], [(seen.index - age / PERIOD) as u8; 2]]);
    }
    assert_eq!(mixer.function.stop().skipped, 0);
}

#[test]
fn an_adaptive_loop_has_ticks_without_flows_and_with_an_empty_flow() {
    let mixer = Mixer::start_adaptive(LONG);
    let _first = mixer.domain.create_flow(INPUT);
    mixer.connect("first", INPUT);
    let seen = mixer.seen_next();
    assert_eq!(seen.states, [InputState::Replaced, InputState::Unconnected]);
    assert!(seen.delay < milliseconds(20), "{seen:?}");
    mixer.function.stop();
}
