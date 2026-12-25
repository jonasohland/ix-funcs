//! Runs a media function in this process, with a mock of the control plane.

use std::{net::SocketAddr, time::Duration};

use ix_control::v1::{
    Connection, DesiredState, InputStatus, Instance, OutputFlow, Result as Applied, ScheduledParams,
    function_message::Message, input_status::State, result::Outcome,
};
use ix_core::{
    Loop, MediaFunction, Setup,
    processor::{Info, Processor},
    video::{Accepts, Location},
};
use ix_management::{Error, Settings, serve};
use ix_proto::{
    InvalidField,
    v1::{Colorspace, Range, VideoFormat},
};
use ix_testing::{Domain, Invert, format, proto, read, write};
use mock_control_plane::{ControlPlane, Session, state_from_json};
use tokio::{sync::oneshot, task::JoinHandle, time::timeout};

const INPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1b01";
const OTHER: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1b02";
const OUTPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1b03";
const LOCALHOST: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0);

struct Function {
    stop: oneshot::Sender<()>,
    task: JoinHandle<Result<(), Error>>,
}

impl Function {
    fn start(domain: &Domain, control_plane: &ControlPlane) -> Self {
        Self::start_as::<Invert>(domain, control_plane)
    }

    fn start_as<F: MediaFunction>(domain: &Domain, control_plane: &ControlPlane) -> Self {
        let settings = Settings {
            control_plane: format!("http://{}", control_plane.address()),
            identity: "test-0".into(),
            domain: domain.path().into(),
            gpu: None,
        };
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(serve::<F>(settings, async { stopped.await.unwrap_or_default() }));
        Self { stop, task }
    }

    async fn stop(self) {
        let _ = self.stop.send(());
        timeout(Duration::from_secs(5), self.task).await.unwrap().unwrap().unwrap();
    }
}

fn params(time: u64, offset: u32) -> ScheduledParams {
    let params = proto::Params { offset: Some(offset) };
    ScheduledParams { time, params: Some(to_any(&params)) }
}

fn to_any<M: prost::Name>(message: &M) -> prost_types::Any {
    prost_types::Any::from_msg(message).unwrap()
}

fn instance() -> Instance {
    Instance {
        name: "invert".into(),
        outputs: vec![OutputFlow { output: "output".into(), flow_id: OUTPUT.into() }],
        config: Some(to_any(&proto::Config { format: Some(format()) })),
        connections: vec![Connection { input: "input".into(), flow_id: INPUT.into() }],
        schedule: vec![params(0, 0)],
    }
}

async fn accept(control_plane: &mut ControlPlane) -> Session {
    timeout(Duration::from_secs(5), control_plane.accept()).await.expect("the function connects")
}

async fn receive(session: &mut Session) -> Message {
    timeout(Duration::from_secs(5), session.receive()).await.expect("there is a message").expect("it is connected")
}

/// Sends a state and returns the result. The states of the inputs are ignored.
async fn apply(session: &mut Session, revision: u64, instance: impl Into<Option<Instance>>) -> Applied {
    session.send(DesiredState { revision, instance: instance.into() }).await.unwrap();
    loop {
        if let Message::Result(result) = receive(session).await {
            assert_eq!(result.revision, revision);
            return result;
        }
    }
}

async fn expect_applied(session: &mut Session, revision: u64, instance: impl Into<Option<Instance>>) {
    let result = apply(session, revision, instance).await;
    assert_eq!(result.outcome(), Outcome::Applied, "{result:?}");
}

/// Waits until the input has this state.
async fn expect_input(session: &mut Session, flow_id: &str, state: State) -> InputStatus {
    loop {
        if let Message::Input(status) = receive(session).await
            && status.flow_id == flow_id
            && status.state() == state
        {
            assert_eq!(status.input, "input");
            return status;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn applies_the_differences_between_states() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let mut other = domain.create_flow(OTHER);
    let mut control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start(&domain, &control_plane);

    let mut session = accept(&mut control_plane).await;
    assert_eq!((&*session.registration.identity, &*session.registration.function), ("test-0", "testing-invert"));
    assert!(!session.registration.process_id.is_empty());

    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Connected).await;
    write(&mut input, 1000, 1);
    let mut output = domain.open_flow(OUTPUT);
    assert_eq!(read(&mut output, 1000), Some(!1));

    // Other parameters, with a change at the time of the grain 1002.
    let mut desired = instance();
    desired.schedule = vec![params(0, 5), params(1002 * 20_000_000, 7)];
    expect_applied(&mut session, 2, desired.clone()).await;
    for (index, expected) in [(1001, 4), (1002, 6)] {
        write(&mut input, index, 0);
        assert_eq!(read(&mut output, index), Some(expected));
    }

    // Another flow.
    desired.connections[0].flow_id = OTHER.into();
    expect_applied(&mut session, 3, desired.clone()).await;
    expect_input(&mut session, OTHER, State::Connected).await;
    write(&mut other, 1003, 1);
    assert_eq!(read(&mut output, 1003), Some((!1_u8).wrapping_add(7)));

    // Another name creates a new instance with a new output flow. MXL opens it only after the reader
    // of the old one is released.
    drop(output);
    desired.name = "renamed".into();
    let result = apply(&mut session, 4, desired).await;
    assert_eq!((result.outcome(), &*result.instance), (Outcome::Applied, "renamed"));
    expect_input(&mut session, OTHER, State::Connected).await;
    write(&mut other, 1004, 2);
    let mut output = domain.open_flow(OUTPUT);
    assert_eq!(read(&mut output, 1004), Some((!2_u8).wrapping_add(7)));

    let result = apply(&mut session, 5, None).await;
    assert_eq!((result.outcome(), &*result.instance), (Outcome::Applied, ""));
    drop(output);
    assert!(domain.mxl.flow_definition(OUTPUT).is_err());
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn keeps_its_instance_if_a_state_is_rejected() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let mut control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start(&domain, &control_plane);
    let mut session = accept(&mut control_plane).await;
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Connected).await;

    type Change = fn(&mut Instance);
    let changes: [(&str, Change); 10] = [
        ("schedule[1].params.offset: 256 is above", |i| i.schedule.push(params(1, 256))),
        ("schedule: the schedule is empty", |i| i.schedule.clear()),
        ("schedule: the times", |i| i.schedule.push(params(0, 1))),
        ("config.format.pixel: is missing", |i| i.config = Some(to_any(&proto::Config { format: None }))),
        ("config.format.range: FULLPROTECT is not allowed", |i| {
            let format = VideoFormat {
                colorspace: Some(Colorspace::Bt2100.into()),
                range: Some(Range::Fullprotect.into()),
                ..format()
            };
            i.config = Some(to_any(&proto::Config { format: Some(format) }));
        }),
        ("config: is missing", |i| i.config = None),
        ("config: ", |i| i.config = Some(to_any(&proto::Params { offset: None }))),
        ("connections[0].input: the function has no input", |i| i.connections[0].input = "x".into()),
        ("connections[1].input: input is used twice", |i| i.connections.push(i.connections[0].clone())),
        ("name: is missing", |i| i.name.clear()),
    ];
    for (revision, (error, change)) in (2..).zip(changes) {
        let mut desired = instance();
        change(&mut desired);
        let result = apply(&mut session, revision, desired).await;
        assert_eq!((result.outcome(), &*result.instance), (Outcome::Rejected, "invert"));
        assert!(result.error.starts_with(error), "{}", result.error);
    }

    write(&mut input, 1000, 1);
    assert_eq!(read(&mut domain.open_flow(OUTPUT), 1000), Some(!1));

    // The missing output is found when the instance is created.
    let mut desired = instance();
    desired.outputs[0].output = "x".into();
    let result = apply(&mut session, 20, desired).await;
    assert_eq!((result.outcome(), &*result.instance), (Outcome::Failed, ""));
    expect_applied(&mut session, 21, instance()).await;
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn releases_the_flow_of_a_removed_connection() {
    // Only used here, because the other tests run in the same process.
    const FLOW: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1b04";
    let is_mapped = || std::fs::read_to_string("/proc/self/maps").unwrap().contains(FLOW);
    let domain = Domain::new();
    let input = domain.create_flow(FLOW);
    let mut control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start(&domain, &control_plane);
    let mut session = accept(&mut control_plane).await;
    let mut desired = instance();
    desired.connections[0].flow_id = FLOW.into();
    expect_applied(&mut session, 1, desired.clone()).await;
    expect_input(&mut session, FLOW, State::Connected).await;

    desired.connections.clear();
    expect_applied(&mut session, 2, desired).await;
    drop(input);
    timeout(Duration::from_secs(5), async {
        while is_mapped() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the function releases the flow");
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn opens_a_flow_when_it_exists() {
    let domain = Domain::new();
    let mut control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start(&domain, &control_plane);
    let mut session = accept(&mut control_plane).await;
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Opening).await;

    let wrong = domain.create_flow_with_rate(INPUT, 25);
    let status = expect_input(&mut session, INPUT, State::NotAccepted).await;
    assert!(status.error.contains("is not accepted"), "{}", status.error);
    drop(wrong);

    let mut input = domain.create_flow(INPUT);
    expect_input(&mut session, INPUT, State::Connected).await;
    write(&mut input, 1000, 1);
    let mut output = domain.open_flow(OUTPUT);
    assert_eq!(read(&mut output, 1000), Some(!1));

    drop(input);
    expect_input(&mut session, INPUT, State::Opening).await;
    let mut input = domain.create_flow(INPUT);
    expect_input(&mut session, INPUT, State::Connected).await;
    write(&mut input, 1005, 2);
    assert_eq!(read(&mut output, 1005), Some(!2));
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn continues_without_the_control_plane() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let mut control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let address = control_plane.address();
    let function = Function::start(&domain, &control_plane);
    let mut session = accept(&mut control_plane).await;
    let process_id = session.registration.process_id.clone();
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Connected).await;
    write(&mut input, 1000, 1);
    let mut output = domain.open_flow(OUTPUT);
    assert_eq!(read(&mut output, 1000), Some(!1));

    drop(session);
    drop(control_plane);
    tokio::time::sleep(Duration::from_millis(300)).await;
    write(&mut input, 1001, 2);
    assert_eq!(read(&mut output, 1001), Some(!2));

    let mut control_plane = ControlPlane::start(address).await.unwrap();
    let mut session = accept(&mut control_plane).await;
    assert_eq!(session.registration.process_id, process_id);
    // The function reports its inputs without a new state.
    expect_input(&mut session, INPUT, State::Connected).await;
    // The same state does not interrupt the instance, so the output flow stays valid.
    expect_applied(&mut session, 1, instance()).await;
    write(&mut input, 1002, 3);
    assert_eq!(read(&mut output, 1002), Some(!3));
    function.stop().await;
}

/// Accepts only an offset below the width of the picture.
struct Checked;

impl MediaFunction for Checked {
    const NAME: &str = "testing-checked";
    const VERSION: &str = "0";
    type Config = proto::Config;
    type Params = proto::Params;

    fn check_params(
        config: &proto::native::ix_testing_config,
        params: &proto::native::ix_testing_params,
    ) -> Result<(), InvalidField> {
        if params.offset < config.format.width {
            return Ok(());
        }
        Err(InvalidField::new("offset", "is not below the width"))
    }

    fn setup(
        config: &proto::native::ix_testing_config,
        setup: &mut Setup<proto::native::ix_testing_params>,
    ) -> ix_core::Result<()> {
        Invert::setup(config, setup)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn checks_all_parameter_sets_of_a_state() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let mut control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start_as::<Checked>(&domain, &control_plane);
    let mut session = accept(&mut control_plane).await;
    let mut desired = instance();
    desired.schedule = vec![params(0, 95)];
    expect_applied(&mut session, 1, desired.clone()).await;
    expect_input(&mut session, INPUT, State::Connected).await;

    desired.schedule = vec![params(0, 1), params(1, 96)];
    let result = apply(&mut session, 2, desired).await;
    assert_eq!((result.outcome(), &*result.instance), (Outcome::Rejected, "invert"));
    assert_eq!(result.error, "schedule[1].params.offset: is not below the width");

    write(&mut input, 1000, 0);
    assert_eq!(read(&mut domain.open_flow(OUTPUT), 1000), Some(255_u8.wrapping_add(95)));
    function.stop().await;
}

/// Fails in the first tick.
struct Failing;

impl Processor<proto::native::ix_testing_params, ()> for Failing {
    fn process(&mut self, _: Info<proto::native::ix_testing_params, ()>) -> ix_core::Result<()> {
        Err(ix_core::Error::Unsupported("test".into()))
    }
}

impl MediaFunction for Failing {
    const NAME: &str = "testing-failing";
    const VERSION: &str = "0";
    type Config = proto::Config;
    type Params = proto::Params;

    fn setup(
        config: &proto::native::ix_testing_config,
        setup: &mut Setup<proto::native::ix_testing_params>,
    ) -> ix_core::Result<()> {
        let input = setup.video_input("input", Location::Host, Accepts::Only(config.format))?;
        let output = setup.video_output("output", Location::Host, &config.format)?;
        setup.follow(
            input,
            Loop { inputs: vec![input], outputs: vec![output], prepare: |_, _: &_| (), process: Failing },
        )
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reports_a_failed_loop_before_it_ends() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let mut control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start_as::<Failing>(&domain, &control_plane);
    let mut session = accept(&mut control_plane).await;
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Connected).await;
    expect_applied(&mut session, 2, instance()).await;
    let mut invalid = instance();
    invalid.schedule.clear();
    assert_eq!(apply(&mut session, 3, invalid).await.outcome(), Outcome::Rejected);
    write(&mut input, 1000, 1);

    let Message::Failure(failure) = receive(&mut session).await else { panic!("the message is not a failure") };
    assert!(failure.error.contains("test"), "{}", failure.error);
    assert_eq!(failure.revision, 2);
    assert!(timeout(Duration::from_secs(5), session.receive()).await.unwrap().is_none());
    // The function also ends if the control plane does not end the connection.
    let result = timeout(Duration::from_secs(5), function.task).await.unwrap().unwrap();
    assert!(matches!(result, Err(Error::Loop(_))), "{result:?}");
}

#[tokio::test]
async fn rejects_an_invalid_address() {
    let domain = Domain::new();
    for address in ["control-plane:50051", "https://control-plane:50051", "ftp://control-plane", "http://", "a b"] {
        let settings = Settings {
            control_plane: address.into(),
            identity: "test-0".into(),
            domain: domain.path().into(),
            gpu: None,
        };
        let result = timeout(Duration::from_secs(5), serve::<Invert>(settings, std::future::pending())).await;
        assert!(matches!(result, Ok(Err(Error::Settings(_)))), "{address}: {result:?}");
    }
}

#[test]
fn a_state_can_be_written_as_json() {
    let json = format!(
        r#"{{
            "revision": 1,
            "instance": {{
                "name": "invert",
                "outputs": [{{"output": "output", "flowId": "{OUTPUT}"}}],
                "config": {{
                    "@type": "type.googleapis.com/ix.testing.v1.Config",
                    "format": {{
                        "pixel": "PIXEL_V210", "width": 96, "height": 48, "rate": {{"numerator": 50, "denominator": 1}}
                    }}
                }},
                "connections": [{{"input": "input", "flowId": "{INPUT}"}}],
                "schedule": [{{"params": {{"@type": "type.googleapis.com/ix.testing.v1.Params", "offset": 3}}}}]
            }}
        }}"#
    );
    let state = state_from_json(&json).unwrap();
    let instance = state.instance.unwrap();
    let config: proto::Config = instance.config.unwrap().to_msg().unwrap();
    assert_eq!(config, proto::Config { format: Some(format()) });
    let params: proto::Params = instance.schedule[0].params.as_ref().unwrap().to_msg().unwrap();
    assert_eq!(params.offset, Some(3));
    assert!(state_from_json(r#"{"unknown": 1}"#).is_err());
}
