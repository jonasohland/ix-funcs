use std::{
    sync::mpsc::{Receiver, Sender, channel},
    thread::sleep,
    time::{Duration, Instant},
};

use ix_core::{
    Assets, Availability, Error, Event, Inputs, Loop, Result, Tables, Tick,
    processor::{Info, InputState, Processor},
    sink::FlowSink,
    source::Source,
    video::{Accepts, Location, VideoFormat},
};
use ix_testing::{Domain, wait_for, write};

use crate::common::*;

const PERIOD: u64 = 20_000_000;
const MAX_REPEATS: u32 = 3;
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
        let domain = Domain::new();
        let mut setup = setup(&domain);
        let [first, second] =
            ["first", "second"].map(|name| setup.video_input(name, Location::Host, accepts.clone()).unwrap());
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
        setup.timeline(format().rate, MAX_REPEATS, declaration).unwrap();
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
    let VideoFormat { pixel, width, height, .. } = format();
    let mixer = Mixer::start(Accepts::UpTo { pixels: vec![pixel], width, height }, LONG);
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
