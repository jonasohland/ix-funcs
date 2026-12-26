//! Runs the function with a control plane and compares its output with calculated samples.

use std::time::Duration;

use ix_control::v1::{
    Connection, DesiredState, Instance, OutputFlow, Result as Applied, Row, ScheduledParams, TableStatus, TableUpdate,
    function_message::Message, input_status, result::Outcome, table_status,
};
use ix_core::{
    Availability,
    audio::{AudioBuffer, AudioSink, AudioSource},
    source::Source,
};
use ix_management::{Settings, serve};
use ix_testing::{Domain, wait_for};
use mock_control_plane::{ControlPlane, Session, Watch};
use prost::{Message as _, Name};
use prost_types::Any;
use tokio::time::timeout;

use crate::{
    AudioMatrix,
    proto::{Config, Crosspoint, Output, Params},
};

const INPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1c01";
const OUTPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1c02";
const BLOCK_SIZE: u32 = 480;
/// 10 ms.
const PERIOD: u64 = 10_000_000;
const FIRST: u64 = 1000;

fn any<M: Name>(message: &M) -> Any {
    Any::from_msg(message).unwrap()
}

fn params(time: u64, mute: bool) -> ScheduledParams {
    ScheduledParams { time, params: Some(any(&Params { mute: Some(mute), mute_ramp_ms: Some(0) })) }
}

fn instance(channels: u32, schedule: Vec<ScheduledParams>) -> Instance {
    let config = Config { inputs: Some(channels), outputs: Some(channels), block_size: None };
    Instance {
        name: "matrix".into(),
        outputs: vec![OutputFlow { output: "output".into(), flow_id: OUTPUT.into() }],
        config: Some(any(&config)),
        connections: vec![Connection { input: "input".into(), flow_id: INPUT.into() }],
        schedule,
        assets: vec![],
    }
}

fn crosspoint(index: u32, gain: f32, ramp_ms: u32) -> Row {
    let value = Crosspoint { gain: Some(gain), ramp_ms: Some(ramp_ms) }.encode_to_vec();
    Row { table: "crosspoints".into(), index, value }
}

fn output(index: u32, gain: f32, mute: bool) -> Row {
    let value = Output { gain: Some(gain), mute: Some(mute), ramp_ms: Some(0) }.encode_to_vec();
    Row { table: "outputs".into(), index, value }
}

async fn within<T>(future: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(10), future).await.expect("the function answers in time")
}

struct Test {
    control_plane: ControlPlane,
    session: Session,
    function: tokio::task::JoinHandle<Result<(), ix_management::Error>>,
}

impl Drop for Test {
    fn drop(&mut self) {
        self.function.abort();
    }
}

impl Test {
    async fn start(domain: &Domain) -> Self {
        let control_plane = ControlPlane::start("127.0.0.1:0".parse().unwrap()).await.unwrap();
        let settings = Settings {
            control_plane: format!("http://{}", control_plane.address()),
            identity: "matrix-0".into(),
            domain: domain.path().into(),
            gpu: None,
        };
        let function = tokio::spawn(serve::<AudioMatrix>(settings, std::future::pending()));
        let session = within(control_plane.accept()).await;
        Self { control_plane, session, function }
    }

    async fn receive<T>(&mut self, select: impl Fn(Message) -> Option<T>) -> T {
        within(async {
            loop {
                if let Some(value) = select(self.session.receive().await.expect("the function is connected")) {
                    return value;
                }
            }
        })
        .await
    }

    async fn apply(&mut self, instance: Instance) -> Applied {
        self.session.send(DesiredState { revision: 1, instance: Some(instance) }).await.unwrap();
        self.receive(|message| match message {
            Message::Result(result) => Some(result),
            _ => None,
        })
        .await
    }

    async fn update(&mut self, watch: &Watch, version: u64, snapshot: bool, rows: Vec<Row>) -> TableStatus {
        watch.send(TableUpdate { version, time: 0, snapshot, more: false, rows }).await.unwrap();
        self.receive(|message| match message {
            Message::Tables(status) if status.version == version => Some(status),
            _ => None,
        })
        .await
    }

    async fn expect_update(&mut self, watch: &Watch, version: u64, snapshot: bool, rows: Vec<Row>) {
        let status = self.update(watch, version, snapshot, rows).await;
        assert_eq!(status.state(), table_status::State::Applied, "{status:?}");
    }
}

/// Integers, so that sums with gains such as 0.5 are exact.
fn sample(channel: usize, index: u64, position: usize) -> f32 {
    ((channel * 31 + index as usize * 17 + position * 7) % 1000) as f32 - 500.0
}

/// The flows and the next block.
struct Audio {
    input: AudioSink,
    output: AudioSource,
    channels: u32,
    index: u64,
}

impl Audio {
    /// Processes a block with these samples of all channels.
    fn process_with(&mut self, value: impl Fn(usize, usize) -> f32) -> AudioBuffer {
        let mut block = AudioBuffer::new(self.channels, BLOCK_SIZE);
        for (channel, samples) in block.channels_mut().enumerate() {
            samples.iter_mut().enumerate().for_each(|(position, sample)| *sample = value(channel, position));
        }
        assert!(self.input.write(self.index, &block).unwrap());
        assert_eq!(wait_for(&mut self.output, self.index), Availability::Ready);
        assert_eq!(self.output.read(self.index, &mut block).unwrap(), Availability::Ready);
        self.index += 1;
        block
    }

    /// Processes a block and compares each output with the sum of the inputs.
    fn expect_gains(&mut self, gain: impl Fn(usize, usize) -> f32) {
        let index = self.index;
        let block = self.process_with(|channel, position| sample(channel, index, position));
        for (output, samples) in block.channels().enumerate() {
            let gains: Vec<f32> = (0..self.channels as usize).map(|input| gain(output, input)).collect();
            for (position, actual) in samples.iter().enumerate() {
                let products = gains.iter().enumerate().map(|(input, gain)| sample(input, index, position) * gain);
                assert_eq!(*actual, products.sum::<f32>(), "block {index}, output {output}, sample {position}");
            }
        }
    }
}

/// Starts the function with this snapshot and processes the first block, in which the input fades in.
async fn start(domain: &Domain, channels: u32, schedule: Vec<ScheduledParams>, rows: Vec<Row>) -> (Test, Watch, Audio) {
    let input = domain.create_audio_flow(INPUT, channels, BLOCK_SIZE);
    let mut test = Test::start(domain).await;
    let result = test.apply(instance(channels, schedule)).await;
    assert_eq!(result.outcome(), Outcome::Applied, "{result:?}");
    test.receive(|message| match message {
        Message::Input(status) => (status.state() == input_status::State::Connected).then_some(()),
        _ => None,
    })
    .await;
    let watch = within(test.control_plane.accept_watch()).await;
    let output = domain.open_audio_flow(OUTPUT, BLOCK_SIZE);
    assert_eq!(output.newest().unwrap(), None);
    test.expect_update(&watch, 1, true, rows).await;
    let mut audio = Audio { input, output, channels, index: FIRST };
    audio.process_with(|_, _| 0.0);
    (test, watch, audio)
}

#[tokio::test(flavor = "multi_thread")]
async fn mixes_all_channels() {
    const CHANNELS: u32 = 64;
    let domain = Domain::new();
    // The first snapshot has no ramp, although its rows have one.
    let diagonal = (0..CHANNELS).map(|channel| crosspoint(channel * CHANNELS + channel, 1.0, 5)).collect();
    let (mut test, watch, mut audio) = start(&domain, CHANNELS, vec![params(0, false)], diagonal).await;
    audio.expect_gains(|output, input| f32::from(u8::from(output == input)));

    let gain = |output: usize, input: usize| ((output * 5 + input * 3) % 9) as f32 / 4.0 - 1.0;
    let rows = (0..CHANNELS * CHANNELS)
        .map(|index| crosspoint(index, gain((index / CHANNELS) as usize, (index % CHANNELS) as usize), 0))
        .collect();
    test.expect_update(&watch, 2, false, rows).await;
    audio.expect_gains(gain);
    audio.expect_gains(gain);

    let rows = vec![output(3, 0.5, false), output(4, 1.0, true), crosspoint(5 * CHANNELS, 0.0, 0)];
    test.expect_update(&watch, 3, false, rows).await;
    let changed = |output: usize, input: usize| match (output, input) {
        (3, _) => gain(output, input) * 0.5,
        (4, _) | (5, 0) => 0.0,
        _ => gain(output, input),
    };
    audio.expect_gains(changed);

    test.expect_update(&watch, 4, false, vec![output(4, 1.0, false)]).await;
    audio.expect_gains(|output, input| if output == 4 { gain(output, input) } else { changed(output, input) });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ramp_continues_through_a_snapshot_and_a_gap() {
    /// 40 ms are 4 blocks.
    const RAMP_MS: u32 = 40;
    let domain = Domain::new();
    let (mut test, watch, mut audio) = start(&domain, 2, vec![params(0, false)], vec![]).await;
    let expect = |audio: &mut Audio, from: f32, to: f32| {
        let index = audio.index;
        let block = audio.process_with(|channel, _| if channel == 1 { 100.0 } else { 7.0 });
        for (position, actual) in block.channel(0).iter().enumerate() {
            let expected = 100.0 * (from + (to - from) * position as f32 / BLOCK_SIZE as f32);
            assert!((actual - expected).abs() < 1e-3, "block {index}, sample {position}: {actual}, not {expected}");
        }
        assert!(block.channel(1).iter().all(|sample| *sample == 0.0));
    };
    let on = || vec![crosspoint(1, 1.0, RAMP_MS)];
    test.expect_update(&watch, 2, false, on()).await;
    expect(&mut audio, 0.0, 0.25);
    // The same values do not start the ramp again.
    test.expect_update(&watch, 3, true, on()).await;
    expect(&mut audio, 0.25, 0.5);
    test.expect_update(&watch, 4, false, on()).await;
    expect(&mut audio, 0.5, 0.75);
    expect(&mut audio, 0.75, 1.0);
    expect(&mut audio, 1.0, 1.0);

    // A new target starts from the current gain, and the ramp ends in the middle of a block.
    test.expect_update(&watch, 5, false, vec![crosspoint(1, 0.0, 20)]).await;
    expect(&mut audio, 1.0, 0.5);
    test.expect_update(&watch, 6, false, vec![crosspoint(1, 1.0, 5)]).await;
    let block = audio.process_with(|_, _| 100.0);
    assert_eq!((block.channel(0)[0], block.channel(0)[120]), (50.0, 75.0));
    assert!(block.channel(0)[240..].iter().all(|sample| *sample == 100.0));

    // The writer skips two blocks, and MXL replaces them with silence. The ramp ends at the same time.
    test.expect_update(&watch, 7, false, vec![crosspoint(1, 0.0, RAMP_MS)]).await;
    expect(&mut audio, 1.0, 0.75);
    audio.index += 2;
    expect(&mut audio, 0.25, 0.0);
    expect(&mut audio, 0.0, 0.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn mutes_at_the_time_in_the_schedule() {
    let domain = Domain::new();
    let schedule = vec![params(0, false), params((FIRST + 2) * PERIOD + 1, true), params((FIRST + 5) * PERIOD, false)];
    let (_test, _watch, mut audio) = start(&domain, 2, schedule, vec![crosspoint(1, 1.0, 0)]).await;
    for gain in [1.0, 1.0, 0.0, 0.0, 1.0] {
        audio.expect_gains(|output, input| if (output, input) == (0, 1) { gain } else { 0.0 });
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_wrong_values() {
    let domain = Domain::new();
    let mut test = Test::start(&domain).await;
    let config = Config { inputs: Some(2), outputs: Some(2), block_size: Some(100) };
    let result = test.apply(Instance { config: Some(any(&config)), ..instance(2, vec![params(0, false)]) }).await;
    assert_eq!(result.outcome(), Outcome::Rejected);
    assert_eq!(result.error, "config.block_size: must be a multiple of 48 up to 2400");
    drop(test);

    let (mut test, watch, _audio) = start(&domain, 2, vec![params(0, false)], vec![]).await;
    for (version, row) in [(2, crosspoint(0, 17.0, 0)), (3, crosspoint(4, 1.0, 0)), (4, output(2, 1.0, false))] {
        let status = test.update(&watch, version, false, vec![row]).await;
        assert_eq!(status.state(), table_status::State::Rejected, "{version}");
    }
}
