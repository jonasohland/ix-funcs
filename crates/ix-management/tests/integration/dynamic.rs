use std::{
    error::Error,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

use ix_control::v1::{
    Connection, DesiredState, Instance, OutputFlow, function_message::Message, input_status, output_status,
    result::Outcome,
};
use ix_function_testing::{scheduled_params, to_any};
use ix_management::{Context, DynamicFunction, Monitor, Names, Port, PortError, Update, serve_dynamic};
use ix_packet_flow::{Config, EntryInfo, Read, Reader, Writer};
use ix_proto::{InvalidField, text};
use ix_testing::{
    Domain, format,
    proto::{
        self, PacketOutput, PacketParams,
        native::{ix_testing_config, ix_testing_packet_output, ix_testing_packet_params},
    },
};
use mock_control_plane::{ControlPlane, Session};

use crate::common::{
    Function, INPUT, OTHER, OUTPUT, accept, apply, expect_applied, receive, start_with, text as text_asset,
};

/// An output with this value fails directly after it was opened.
const FAILING: u32 = 254;
const FAILS_THE_PREVIOUS_OUTPUT: u32 = 253;

/// An output writes its value after each change. An input fails when its flow is closed.
struct Packets {
    domain: PathBuf,
    previous_output: Option<Monitor>,
}

struct Input {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

struct Output {
    writer: Writer,
    settings: ix_testing_packet_output,
}

impl Output {
    fn write(&mut self) -> ix_packet_flow::Result<()> {
        self.writer.write(&[self.settings.value as u8], EntryInfo { keyframe: true, ..EntryInfo::default() })
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}

fn wait_until_closed(mut reader: Reader, stop: &AtomicBool, monitor: &Monitor) {
    let mut data = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        match reader.read(&mut data).unwrap() {
            Read::Pending => drop(reader.wait(Duration::from_millis(10)).unwrap()),
            Read::Closed => return monitor.fail("the flow is closed"),
            _ => {}
        }
    }
}

impl DynamicFunction for Packets {
    const NAME: &str = "testing-packets";
    const VERSION: &str = "0";
    type Config = proto::Config;
    type Params = PacketParams;
    type Input = Input;
    type Output = Output;

    fn check_params(
        _: &ix_testing_config,
        params: &ix_testing_packet_params,
        names: &Names,
    ) -> Result<(), InvalidField> {
        if let Some(name) = names.outputs.iter().find(|name| find(params, name).is_none()) {
            return Err(InvalidField::new("outputs", format!("there is no entry for {name}")));
        }
        Ok(())
    }

    fn create(_: &ix_testing_config, context: Context) -> Result<Self, Box<dyn Error + Send + Sync>> {
        if context.name == "broken" {
            return Err("test".into());
        }
        Ok(Self { domain: context.domain, previous_output: None })
    }

    fn open_input(&mut self, port: Port, _: &ix_testing_packet_params, monitor: Monitor) -> Result<Input, PortError> {
        let reader = Reader::open(&self.domain, port.flow_id)?;
        if reader.definition() != "test" {
            return Err(PortError::NotAccepted("the definition is unknown".into()));
        }
        let stop = Arc::<AtomicBool>::default();
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || wait_until_closed(reader, &stopped, &monitor));
        Ok(Input { stop, thread: Some(thread) })
    }

    fn open_output(
        &mut self,
        port: Port,
        params: &ix_testing_packet_params,
        monitor: Monitor,
    ) -> Result<Output, PortError> {
        let settings = *find(params, port.name).expect("the parameters were checked");
        let mut output = Output { writer: create_flow(&self.domain, port.flow_id, "test")?, settings };
        output.write()?;
        if settings.value == FAILING {
            monitor.fail("test");
            monitor.fail("test again");
        }
        if settings.value == FAILS_THE_PREVIOUS_OUTPUT
            && let Some(previous) = self.previous_output.replace(monitor)
        {
            previous.fail("previous");
        }
        Ok(output)
    }

    fn update_input(&mut self, _: &mut Input, _: Port, _: &ix_testing_packet_params) -> Update {
        Update::Applied
    }

    fn update_output(&mut self, output: &mut Output, port: Port, params: &ix_testing_packet_params) -> Update {
        let settings = *find(params, port.name).expect("the parameters were checked");
        if settings.format != output.settings.format {
            return Update::Reopen;
        }
        if settings.value != output.settings.value {
            output.settings = settings;
            output.write().unwrap();
        }
        Update::Applied
    }
}

fn find<'a>(params: &'a ix_testing_packet_params, name: &str) -> Option<&'a ix_testing_packet_output> {
    params.outputs[..params.outputs_count as usize].iter().find(|settings| text(&settings.output) == name)
}

fn create_flow(domain: impl Into<PathBuf>, id: &str, definition: &str) -> ix_packet_flow::Result<Writer> {
    Writer::create(domain.into(), id, definition, Config { slot_count: 4, slot_size: 64 })
}

/// An output with its parameters.
fn output(name: &str, flow_id: &str, value: u32) -> (OutputFlow, PacketOutput) {
    let settings = PacketOutput { output: Some(name.into()), value: Some(value), format: None };
    (OutputFlow { output: name.into(), flow_id: flow_id.into() }, settings)
}

fn input(name: &str, flow_id: &str) -> Connection {
    Connection { input: name.into(), flow_id: flow_id.into() }
}

fn instance(connections: Vec<Connection>, outputs: Vec<(OutputFlow, PacketOutput)>) -> Instance {
    let (outputs, settings) = outputs.into_iter().unzip();
    Instance {
        name: "packets".into(),
        config: Some(to_any(&proto::Config { format: Some(format()) })),
        connections,
        outputs,
        schedule: vec![scheduled_params(0, &PacketParams { outputs: settings })],
        ..Instance::default()
    }
}

async fn start(domain: &Domain) -> (ControlPlane, Function, Session) {
    start_with(domain, |settings, stop| tokio::spawn(serve_dynamic::<Packets>(settings, stop))).await
}

/// Waits until the output has this state, and returns its error.
async fn expect_output(session: &mut Session, name: &str, state: output_status::State) -> String {
    loop {
        if let Message::Output(status) = receive(session).await
            && (&*status.output, status.state()) == (name, state)
        {
            return status.error;
        }
    }
}

/// The same for an input.
async fn expect_input(session: &mut Session, name: &str, state: input_status::State) -> String {
    loop {
        if let Message::Input(status) = receive(session).await
            && (&*status.input, status.state()) == (name, state)
        {
            return status.error;
        }
    }
}

/// Opens the flow of an output and reads its entry.
fn open(domain: &Domain, id: &str, value: u8) -> Reader {
    let mut reader = Reader::open(domain.path(), id).unwrap();
    expect_entry(&mut reader, value);
    reader
}

fn expect_entry(reader: &mut Reader, value: u8) {
    let mut data = Vec::new();
    assert!(matches!(reader.read(&mut data).unwrap(), Read::Entry(_)));
    assert_eq!(data, [value]);
}

#[tokio::test(flavor = "multi_thread")]
async fn adds_and_removes_inputs_and_outputs() {
    let domain = Domain::new();
    let (_control_plane, function, mut session) = start(&domain).await;
    expect_applied(&mut session, 1, instance(vec![], vec![])).await;

    let first = output("first", OUTPUT, 1);
    expect_applied(&mut session, 2, instance(vec![], vec![first.clone()])).await;
    expect_output(&mut session, "first", output_status::State::Active).await;
    let first_reader = open(&domain, OUTPUT, 1);

    let second = output("second", OTHER, 2);
    let desired = instance(vec![input("input", OTHER)], vec![second, first.clone()]);
    expect_applied(&mut session, 3, desired).await;
    expect_input(&mut session, "input", input_status::State::Connected).await;
    let second_reader = open(&domain, OTHER, 2);

    // The function decides that this output needs another flow, and the input opens the new one.
    let mut second = output("second", OTHER, 3);
    second.1.format = Some(1);
    expect_applied(&mut session, 4, instance(vec![input("input", OTHER)], vec![first.clone(), second])).await;
    assert!(second_reader.is_closed());
    let error = expect_input(&mut session, "input", input_status::State::Opening).await;
    assert_eq!(error, "the flow is closed");
    expect_input(&mut session, "input", input_status::State::Connected).await;
    let second_reader = open(&domain, OTHER, 3);

    // Another output takes the flow in the same state.
    expect_applied(&mut session, 5, instance(vec![], vec![first, output("third", OTHER, 4)])).await;
    assert!(second_reader.is_closed());
    expect_output(&mut session, "third", output_status::State::Active).await;
    let third_reader = open(&domain, OTHER, 4);

    assert!(!first_reader.is_closed());
    expect_applied(&mut session, 6, None).await;
    assert!(first_reader.is_closed() && third_reader.is_closed());
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn applies_new_parameters_to_an_open_output() {
    let domain = Domain::new();
    let (_control_plane, function, mut session) = start(&domain).await;
    let with_values = |first, second| {
        instance(vec![input("input", OUTPUT)], vec![output("first", OUTPUT, first), output("second", OTHER, second)])
    };
    expect_applied(&mut session, 1, with_values(1, 2)).await;
    expect_output(&mut session, "second", output_status::State::Active).await;
    expect_input(&mut session, "input", input_status::State::Connected).await;
    let (mut first, mut second) = (open(&domain, OUTPUT, 1), open(&domain, OTHER, 2));

    // Nothing is closed, so the result is the only message.
    session.send(DesiredState { revision: 2, instance: Some(with_values(3, 2)) }).await.unwrap();
    let message = receive(&mut session).await;
    assert!(matches!(&message, Message::Result(result) if result.outcome() == Outcome::Applied), "{message:?}");
    expect_entry(&mut first, 3);
    assert!(matches!(second.read(&mut Vec::new()).unwrap(), Read::Pending));

    // An output that is opened later gets the newest parameters.
    let mut desired = with_values(4, 5);
    desired.outputs[1].flow_id = INPUT.into();
    expect_applied(&mut session, 3, desired).await;
    expect_output(&mut session, "second", output_status::State::Active).await;
    expect_entry(&mut first, 4);
    assert!(second.is_closed());
    open(&domain, INPUT, 5);
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_input_or_output_does_not_affect_the_others() {
    let domain = Domain::new();
    let in_use = create_flow(domain.path(), OTHER, "test").unwrap();
    let wrong = create_flow(domain.path(), INPUT, "wrong").unwrap();
    let (_control_plane, function, mut session) = start(&domain).await;
    let failing = output("failing", "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1b05", FAILING);
    let desired =
        instance(vec![input("input", INPUT)], vec![output("blocked", OTHER, 1), output("good", OUTPUT, 2), failing]);
    expect_applied(&mut session, 1, desired).await;

    let (mut is_active, mut failures) = (false, 0);
    let (mut input_error, mut blocked_error) = (String::new(), String::new());
    while !is_active || failures < 3 || input_error.is_empty() || blocked_error.is_empty() {
        match receive(&mut session).await {
            Message::Input(status) if status.state() == input_status::State::NotAccepted => input_error = status.error,
            Message::Output(status) => match &*status.output {
                "blocked" => blocked_error = status.error,
                "good" => is_active = status.state() == output_status::State::Active,
                _ if status.error.is_empty() => {}
                _ => {
                    assert_eq!(status.error, "test");
                    failures += 1;
                }
            },
            _ => {}
        }
    }
    assert_eq!(input_error, "the definition is unknown");
    assert!(blocked_error.contains("in use"), "{blocked_error}");
    let good = open(&domain, OUTPUT, 2);

    drop(in_use);
    expect_output(&mut session, "blocked", output_status::State::Active).await;
    drop(wrong);
    expect_input(&mut session, "input", input_status::State::Opening).await;
    let _right = create_flow(domain.path(), INPUT, "test").unwrap();
    expect_input(&mut session, "input", input_status::State::Connected).await;
    assert!(!good.is_closed());
    function.stop().await;
    assert!(good.is_closed());
}

#[tokio::test(flavor = "multi_thread")]
async fn ignores_a_failure_that_is_older_than_the_last_change() {
    let domain = Domain::new();
    let (_control_plane, function, mut session) = start(&domain).await;
    expect_applied(&mut session, 1, instance(vec![], vec![output("output", OUTPUT, FAILS_THE_PREVIOUS_OUTPUT)])).await;
    expect_output(&mut session, "output", output_status::State::Active).await;

    let desired = instance(vec![], vec![output("output", OTHER, FAILS_THE_PREVIOUS_OUTPUT)]);
    expect_applied(&mut session, 2, desired.clone()).await;
    expect_output(&mut session, "output", output_status::State::Active).await;
    let reader = open(&domain, OTHER, FAILS_THE_PREVIOUS_OUTPUT as u8);
    expect_applied(&mut session, 3, desired).await;
    assert!(!reader.is_closed());
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn keeps_everything_open_if_a_state_is_rejected() {
    let domain = Domain::new();
    let (_control_plane, function, mut session) = start(&domain).await;
    let desired = instance(vec![], vec![output("output", OUTPUT, 1)]);
    expect_applied(&mut session, 1, desired.clone()).await;
    expect_output(&mut session, "output", output_status::State::Active).await;
    let reader = open(&domain, OUTPUT, 1);

    type Change = fn(&mut Instance);
    let changes: [(&str, Change); 14] = [
        ("schedule: has 0 entries", |i| i.schedule.clear()),
        ("schedule: has 2 entries", |i| i.schedule.push(i.schedule[0].clone())),
        ("schedule[0].time: must be 0", |i| i.schedule[0].time = 1),
        ("schedule[0].params: is missing", |i| i.schedule[0].params = None),
        ("schedule[0].params.outputs[0].value: 256 is above", |i| {
            i.schedule = instance(vec![], vec![output("output", OUTPUT, 256)]).schedule;
        }),
        ("schedule[0].params.outputs: there is no entry for other", |i| i.outputs[0].output = "other".into()),
        ("assets: is not used", |i| i.assets.push(text_asset("a"))),
        ("deadline_offset: is not used", |i| i.deadline_offset = 1),
        ("config: is missing", |i| i.config = None),
        ("outputs[1].output: output is used twice", |i| i.outputs.push(output("output", OTHER, 1).0)),
        ("outputs[1].flow_id", |i| i.outputs.push(output("other", OUTPUT, 1).0)),
        ("outputs: has 513 entries", |i| i.outputs = vec![i.outputs[0].clone(); 513]),
        ("connections[0].flow_id: is missing", |i| i.connections.push(input("input", ""))),
        ("connections: has 513 entries", |i| i.connections = vec![input("input", INPUT); 513]),
    ];
    for (revision, (error, change)) in (2..).zip(changes) {
        let mut desired = desired.clone();
        change(&mut desired);
        let result = apply(&mut session, revision, desired).await;
        assert_eq!((result.outcome(), &*result.instance), (Outcome::Rejected, "packets"), "{error}");
        assert!(result.error.starts_with(error), "{} instead of {error}", result.error);
    }
    assert!(!reader.is_closed());
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_name_creates_a_new_instance() {
    let domain = Domain::new();
    let (_control_plane, function, mut session) = start(&domain).await;
    let desired = instance(vec![], vec![output("output", OUTPUT, 1)]);
    expect_applied(&mut session, 1, desired.clone()).await;
    expect_output(&mut session, "output", output_status::State::Active).await;
    let reader = open(&domain, OUTPUT, 1);

    let result = apply(&mut session, 2, Instance { name: "broken".into(), ..desired.clone() }).await;
    assert_eq!((result.outcome(), &*result.error, &*result.instance), (Outcome::Failed, "test", ""));
    assert!(reader.is_closed());
    expect_applied(&mut session, 3, Instance { name: "new".into(), ..desired }).await;
    expect_output(&mut session, "output", output_status::State::Active).await;
    open(&domain, OUTPUT, 1);
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn continues_without_the_control_plane() {
    let domain = Domain::new();
    let (control_plane, function, mut session) = start(&domain).await;
    let address = control_plane.address();
    let desired = instance(vec![input("input", OUTPUT)], vec![output("output", OUTPUT, 1)]);
    expect_applied(&mut session, 1, desired.clone()).await;
    expect_input(&mut session, "input", input_status::State::Connected).await;
    let reader = open(&domain, OUTPUT, 1);

    drop((session, control_plane));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!reader.is_closed());
    let control_plane = ControlPlane::start(address).await.unwrap();
    let mut session = accept(&control_plane).await;
    expect_input(&mut session, "input", input_status::State::Connected).await;
    expect_output(&mut session, "output", output_status::State::Active).await;
    expect_applied(&mut session, 1, desired).await;
    assert!(!reader.is_closed());
    function.stop().await;
}
