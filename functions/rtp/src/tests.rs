//! Runs the function with a control plane. The packets are sent through the loopback interface.

use std::{
    collections::VecDeque,
    net::{SocketAddr, UdpSocket},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use ix_control::v1::{Connection, Instance, OutputFlow, input_status, output_status, result::Outcome};
use ix_core::{
    packets::CodedVideo,
    video::{VideoFormat, from_definition},
};
use ix_function_testing::{FunctionTest, scheduled_params, to_any};
use ix_packet_flow::{EntryInfo, Read, Reader, Writer};
use ix_proto::{ToNative, v1::native::ix_rational};
use ix_testing::{Domain, codestream, definition, format};
use socket2::{Socket, Type};

use crate::{
    Rtp, jpeg_xs,
    proto::{Config, Destination, Params, Receiver, Sender, Source, TimeSource},
    settings::frame_size,
};

const INPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1b01";
const FIRST: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1b02";
const SECOND: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1b03";

/// The rate of `ix_testing::format` is 50.
const PERIOD: i64 = 20_000_000;
/// 21 packets with the default size.
const FRAME_SIZE: usize = 30_000;
/// In kbit/s.
const BIT_RATE: u32 = 12_000;
const LOCALHOST: &str = "127.0.0.1";

fn tai() -> i64 {
    crate::engine::now().tai
}

fn frame(index: i64) -> Vec<u8> {
    codestream(96, 48, FRAME_SIZE, index as u64)
}

/// Writes a frame at each multiple of the period.
struct Input {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Input {
    fn start(domain: &Domain, id: &str) -> Self {
        let video =
            CodedVideo { format: format().to_native().unwrap(), media_type: jpeg_xs::MEDIA_TYPE, max_size: FRAME_SIZE };
        let definition = video.to_definition(id, "test", "source").to_string();
        let mut writer = Writer::create(domain.path(), id, &definition, video.ring().unwrap()).unwrap();
        let stop = Arc::<AtomicBool>::default();
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut index = tai() / PERIOD + 1;
            while !stopped.load(Relaxed) {
                std::thread::sleep(Duration::from_nanos((index * PERIOD - tai()).max(0) as u64));
                let time = index * PERIOD;
                let info = EntryInfo {
                    presentation_time: time,
                    decoding_time: time,
                    keyframe: true,
                    discontinuity: false,
                    end_of_frame: true,
                };
                writer.write(&frame(index), info).unwrap();
                index += 1;
            }
        });
        Self { stop, thread: Some(thread) }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        let _ = self.thread.take().unwrap().join();
    }
}

/// Checks that a flow has all frames after the first one.
struct Check {
    reader: Reader,
    last: Option<i64>,
}

impl Check {
    fn open(domain: &Path, id: &str) -> Self {
        Self { reader: Reader::open(domain, id).unwrap(), last: None }
    }

    /// Reads this number of frames and returns the delay of the last one after its presentation time.
    fn frames(&mut self, count: usize) -> Duration {
        let mut data = Vec::new();
        let mut delay = 0;
        for _ in 0..count {
            assert!(self.reader.wait(Duration::from_secs(5)).unwrap(), "there is no frame after {:?}", self.last);
            let result = self.reader.read(&mut data).unwrap();
            let Read::Entry(entry) = result else { panic!("{result:?} after {:?}", self.last) };
            let time = entry.info.presentation_time;
            let index = time / PERIOD;
            assert_eq!(time % PERIOD, 0);
            if let Some(last) = self.last {
                assert_eq!((index, entry.info.discontinuity), (last + 1, false));
            }
            assert!(data == frame(index), "the frame {index} is different");
            self.last = Some(index);
            delay = entry.commit_time as i64 - time;
        }
        Duration::from_nanos(delay.try_into().unwrap())
    }

    /// Ignores all frames until now.
    fn skip(&mut self) {
        while self.reader.read(&mut Vec::new()).unwrap() != Read::Pending {}
        self.last = None;
    }
}

fn free_port() -> u32 {
    UdpSocket::bind((LOCALHOST, 0)).unwrap().local_addr().unwrap().port().into()
}

fn sender(input: &str, ports: &[u32]) -> Sender {
    let path = |port: &u32| Destination { address: Some(LOCALHOST.into()), port: Some(*port), interface: None };
    Sender {
        input: Some(input.into()),
        paths: ports.iter().map(path).collect(),
        offset_us: Some(5000),
        ..Sender::default()
    }
}

fn receiver(output: &str, ports: &[u32]) -> Receiver {
    let path = |port: &u32| Source {
        address: Some(LOCALHOST.into()),
        port: Some(*port),
        interface: Some("lo".into()),
        sender: None,
    };
    Receiver {
        output: Some(output.into()),
        paths: ports.iter().map(path).collect(),
        format: Some(format()),
        bit_rate: Some(BIT_RATE),
        ..Receiver::default()
    }
}

fn instance(senders: Vec<(&str, Sender)>, receivers: Vec<(&str, Receiver)>) -> Instance {
    let connection = |(id, sender): &(&str, Sender)| Connection { input: sender.input().into(), flow_id: (*id).into() };
    let output =
        |(id, receiver): &(&str, Receiver)| OutputFlow { output: receiver.output().into(), flow_id: (*id).into() };
    Instance {
        name: "rtp".into(),
        config: Some(to_any(&Config {})),
        connections: senders.iter().map(connection).collect(),
        outputs: receivers.iter().map(output).collect(),
        schedule: vec![scheduled_params(
            0,
            &Params {
                senders: senders.into_iter().map(|(_, sender)| sender).collect(),
                receivers: receivers.into_iter().map(|(_, receiver)| receiver).collect(),
            },
        )],
        ..Instance::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn adds_and_removes_streams_while_others_continue() {
    let domain = Domain::new();
    let _source = Input::start(&domain, INPUT);
    let mut test = FunctionTest::start_dynamic::<Rtp>(&domain).await;
    let (first, second) = (free_port(), free_port());
    let first = ((INPUT, sender("a", &[first])), (FIRST, receiver("first", &[first])));
    let second = ((INPUT, sender("b", &[second])), (SECOND, receiver("second", &[second])));

    test.expect_applied(1, instance(vec![first.0.clone()], vec![first.1.clone()])).await;
    test.expect_output("first", output_status::State::Active).await;
    let mut first_check = Check::open(domain.path(), FIRST);
    let delay = first_check.frames(10);
    // The packets are sent in 19.2 ms after the offset of 5 ms.
    assert!((Duration::from_millis(23)..Duration::from_millis(40)).contains(&delay), "{delay:?}");

    for revision in [2, 4] {
        let both = instance(vec![first.0.clone(), second.0.clone()], vec![first.1.clone(), second.1.clone()]);
        test.expect_applied(revision, both).await;
        test.expect_output("second", output_status::State::Active).await;
        let mut second_check = Check::open(domain.path(), SECOND);
        second_check.frames(10);
        first_check.frames(10);
        test.expect_applied(revision + 1, instance(vec![first.0.clone()], vec![first.1.clone()])).await;
        assert!(second_check.reader.is_closed());
        first_check.frames(5);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_the_settings_of_open_streams() {
    let domain = Domain::new();
    let _source = Input::start(&domain, INPUT);
    let mut test = FunctionTest::start_dynamic::<Rtp>(&domain).await;
    let ports = [free_port(), free_port()];
    let state = |ports: &[u32], offset, payload_type| {
        let sender = Sender { offset_us: Some(offset), payload_type: Some(payload_type), ..sender("input", ports) };
        let receiver = Receiver { payload_type: Some(payload_type), ..receiver("output", ports) };
        instance(vec![(INPUT, sender)], vec![(FIRST, receiver)])
    };
    test.expect_applied(1, state(&ports[..1], 5000, 96)).await;
    test.expect_output("output", output_status::State::Active).await;
    let mut check = Check::open(domain.path(), FIRST);
    check.frames(5);

    for (revision, ports, offset, payload_type) in
        [(2, &ports[..], 5000, 96), (3, &ports[1..], 5000, 96), (4, &ports[1..], 60_000, 98)]
    {
        test.expect_applied(revision, state(ports, offset, payload_type)).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        check.skip();
        let delay = check.frames(10);
        let offset = Duration::from_micros(offset.into());
        assert!((Duration::from_millis(18)..Duration::from_millis(35)).contains(&(delay - offset)), "{delay:?}");
    }
    assert!(!check.reader.is_closed());

    // Another bit rate needs another flow.
    let mut receiver = receiver("output", &ports[..1]);
    receiver.bit_rate = Some(2 * BIT_RATE);
    test.expect_applied(5, instance(vec![(INPUT, sender("input", &ports[..1]))], vec![(FIRST, receiver)])).await;
    assert!(check.reader.is_closed());
    test.expect_output("output", output_status::State::Active).await;
    Check::open(domain.path(), FIRST).frames(5);
}

/// Forwards packets to another port, except those for which `is_lost` returns true.
struct Relay {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Relay {
    fn start(from: u32, to: u32, delay: Duration, is_lost: impl Fn(u16) -> bool + Send + 'static) -> Self {
        let socket = UdpSocket::bind((LOCALHOST, from as u16)).unwrap();
        socket.set_read_timeout(Some(Duration::from_millis(1))).unwrap();
        let stop = Arc::<AtomicBool>::default();
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut packets = VecDeque::new();
            let mut buffer = [0; 2048];
            while !stopped.load(Relaxed) {
                if let Ok(size) = socket.recv(&mut buffer) {
                    packets.push_back((Instant::now() + delay, buffer[..size].to_vec()));
                }
                while let Some((_, packet)) = packets.pop_front_if(|(time, _)| *time <= Instant::now()) {
                    if !is_lost(u16::from_be_bytes([packet[2], packet[3]])) {
                        // The receiver may be closed already.
                        let _ = socket.send_to(&packet, (LOCALHOST, to as u16));
                    }
                }
            }
        });
        Self { stop, thread: Some(thread) }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        let _ = self.thread.take().unwrap().join();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn combines_two_paths_with_loss_and_different_delays() {
    let domain = Domain::new();
    let _source = Input::start(&domain, INPUT);
    let mut test = FunctionTest::start_dynamic::<Rtp>(&domain).await;
    let (sent, received) = ([free_port(), free_port()], [free_port(), free_port()]);
    let is_stopped = Arc::<AtomicBool>::default();
    let stopped = is_stopped.clone();
    let first =
        Relay::start(sent[0], received[0], Duration::ZERO, move |number| number % 5 == 2 || stopped.load(Relaxed));
    let is_complete = Arc::<AtomicBool>::default();
    let complete = is_complete.clone();
    // No packet is lost on both paths.
    let second = Relay::start(sent[1], received[1], Duration::from_millis(4), move |number| {
        number % 5 != 2 && number % 7 == 3 && !complete.load(Relaxed)
    });
    let state = instance(vec![(INPUT, sender("input", &sent))], vec![(FIRST, receiver("output", &received))]);
    test.expect_applied(1, state).await;
    test.expect_output("output", output_status::State::Active).await;
    let mut check = Check::open(domain.path(), FIRST);
    check.frames(50);

    is_complete.store(true, Relaxed);
    check.frames(5);
    is_stopped.store(true, Relaxed);
    check.frames(20);
    drop(second);
    drop(first);
}

/// The source address that the kernel selects for multicast on the loopback interface.
fn multicast_source() -> String {
    let socket = Socket::new(socket2::Domain::IPV4, Type::DGRAM, None).unwrap();
    socket.bind_device(Some(b"lo")).unwrap();
    socket.connect(&SocketAddr::from(([239, 255, 77, 1], 9)).into()).unwrap();
    socket.local_addr().unwrap().as_socket_ipv4().unwrap().ip().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn uses_multicast() {
    let domain = Domain::new();
    let _source = Input::start(&domain, INPUT);
    let mut test = FunctionTest::start_dynamic::<Rtp>(&domain).await;
    let port = Some(free_port());
    let interface = Some("lo".to_owned());
    let groups = ["239.255.77.1", "239.255.77.2"].map(|group| Some(group.to_owned()));
    let mut sender = sender("input", &[]);
    let mut receivers = [receiver("first", &[]), receiver("second", &[])];
    for address in groups {
        sender.paths.push(Destination { address: address.clone(), port, interface: interface.clone() });
        for (receiver, source) in receivers.iter_mut().zip([multicast_source(), "192.0.2.1".into()]) {
            let source = Some(source);
            receiver.paths.push(Source {
                address: address.clone(),
                port,
                interface: interface.clone(),
                sender: source,
            });
        }
    }
    let [first, second] = receivers;
    test.expect_applied(1, instance(vec![(INPUT, sender)], vec![(FIRST, first), (SECOND, second)])).await;
    test.expect_output("second", output_status::State::Active).await;
    Check::open(domain.path(), FIRST).frames(20);
    // This one only accepts another sender.
    let mut other = Reader::open(domain.path(), SECOND).unwrap();
    assert_eq!(other.read(&mut Vec::new()).unwrap(), Read::Pending);
}

#[tokio::test(flavor = "multi_thread")]
async fn uses_the_arrival_time() {
    let domain = Domain::new();
    let _source = Input::start(&domain, INPUT);
    let mut test = FunctionTest::start_dynamic::<Rtp>(&domain).await;
    let port = free_port();
    let receiver = Receiver { time_source: Some(TimeSource::Arrival.into()), ..receiver("output", &[port]) };
    let sender = Sender { offset_us: Some(100_000), ..sender("input", &[port]) };
    test.expect_applied(1, instance(vec![(INPUT, sender)], vec![(FIRST, receiver)])).await;
    test.expect_output("output", output_status::State::Active).await;
    let mut reader = Reader::open(domain.path(), FIRST).unwrap();
    assert!(reader.wait(Duration::from_secs(5)).unwrap());
    let Read::Entry(entry) = reader.read(&mut Vec::new()).unwrap() else { panic!("there is no frame") };
    let delay = entry.commit_time as i64 - entry.info.presentation_time;
    assert!((15_000_000..40_000_000).contains(&delay), "{delay}");
}

#[tokio::test(flavor = "multi_thread")]
async fn reports_errors_of_streams() {
    let domain = Domain::new();
    let mut test = FunctionTest::start_dynamic::<Rtp>(&domain).await;
    let format = format().to_native().unwrap();
    let video = CodedVideo { format, media_type: "video/H264", max_size: 100 };
    let definition = video.to_definition(INPUT, "test", "source").to_string();
    let other = Writer::create(domain.path(), INPUT, &definition, video.ring().unwrap()).unwrap();

    let port = free_port();
    let blocked = UdpSocket::bind((LOCALHOST, port as u16)).unwrap();
    let mut unknown = receiver("unknown", &[port]);
    unknown.paths[0].interface = Some("ix-missing".into());
    let state = instance(
        vec![(INPUT, sender("input", &[port]))],
        vec![(FIRST, receiver("output", &[port])), (SECOND, unknown)],
    );
    test.expect_applied(1, state).await;
    test.expect_input(input_status::State::NotAccepted).await;
    loop {
        let error = test.expect_output("output", output_status::State::Opening).await;
        if !error.is_empty() {
            assert!(error.contains("in use"), "{error}");
            break;
        }
    }
    drop((blocked, other));
    let _source = Input::start(&domain, INPUT);
    test.expect_output("output", output_status::State::Active).await;
    Check::open(domain.path(), FIRST).frames(5);
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_wrong_settings() {
    let domain = Domain::new();
    let mut test = FunctionTest::start_dynamic::<Rtp>(&domain).await;
    type Change = fn(&mut Sender, &mut Receiver);
    let changes: [(&str, Change); 11] = [
        ("senders: there is no entry for input", |sender, _| sender.input = Some("other".into())),
        ("receivers: there is no entry for output", |_, receiver| receiver.output = Some("other".into())),
        ("senders[0].paths: is empty", |sender, _| sender.paths.clear()),
        ("senders[0].paths[1]: is the same", |sender, _| sender.paths.push(sender.paths[0].clone())),
        ("senders[0].paths[0].address: \"::1\" is not", |sender, _| sender.paths[0].address = Some("::1".into())),
        ("senders[0].paths[0].address: is not a", |sender, _| sender.paths[0].address = Some("0.0.0.0".into())),
        ("senders[0].paths[0].port: 0 is below", |sender, _| sender.paths[0].port = Some(0)),
        ("senders[0].offset_us: is missing", |sender, _| sender.offset_us = None),
        ("receivers[0].paths[0].sender: \"a\" is not", |_, receiver| receiver.paths[0].sender = Some("a".into())),
        ("receivers[0].bit_rate: is missing", |_, receiver| receiver.bit_rate = None),
        ("receivers[0].format.pixel: is not v210", |_, receiver| receiver.format.as_mut().unwrap().pixel = Some(2)),
    ];
    for (revision, (error, change)) in (1..).zip(changes) {
        let (mut sender, mut receiver) = (sender("input", &[5000]), receiver("output", &[5000]));
        change(&mut sender, &mut receiver);
        let mut state = instance(vec![(INPUT, sender)], vec![(FIRST, receiver)]);
        state.connections[0].input = "input".into();
        state.outputs[0].output = "output".into();
        let result = test.apply(revision, state).await;
        assert_eq!(result.outcome(), Outcome::Rejected, "{error}");
        let expected = format!("schedule[0].params.{error}");
        assert!(result.error.starts_with(&expected), "{} instead of {expected}", result.error);
    }
}

#[test]
fn a_received_flow_has_the_bit_rate_of_the_sent_one() {
    let bit_rate = |format, max_size| {
        let video = CodedVideo { format, media_type: "video/jxsv", max_size };
        video.to_definition(INPUT, "test", "packets")["bit_rate"].as_u64().unwrap() as u32
    };
    for (numerator, denominator) in [(50, 1), (60_000, 1001), (24_000, 1001), (25, 1)] {
        let rate = ix_rational { numerator, denominator };
        let format = VideoFormat { rate, ..from_definition(&definition(INPUT, 50)).unwrap() };
        for size in [100, 777_600, 1_036_800, 1_036_801, 4_147_200] {
            let sent = bit_rate(format, size);
            let received = frame_size(sent, rate);
            assert!(received >= size, "{size} at {numerator}/{denominator}");
            assert_eq!(bit_rate(format, received), sent, "{size} at {numerator}/{denominator}");
        }
    }
}
