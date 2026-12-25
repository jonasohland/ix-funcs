//! Runs a media function in this process, with a mock of the control plane.

use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

use ix_control::v1::{
    Asset, AssetStatus, Connection, DesiredState, InputStatus, Instance, OutputFlow, Result as Applied, Row,
    ScheduledParams, TableStatus, TableUpdate, asset_status, function_message::Message, input_status::State,
    result::Outcome, table_status,
};
use ix_core::{
    Asset as AssetSlot, Loop, MediaFunction, Need, Raw, Setup, Table,
    processor::{Info, Processor},
    video::{Accepts, Location},
};
use ix_management::{Error, Settings, serve};
use ix_proto::{
    InvalidField,
    v1::{Colorspace, Range, VideoFormat},
};
use ix_testing::{Domain, Invert, format, proto, read, write};
use mock_control_plane::{ControlPlane, Fetch, Session, Watch, state_from_json};
use prost::Message as _;
use sha2::{Digest, Sha256};
use tokio::{sync::oneshot, task::JoinHandle, time::timeout};
use tonic::Status;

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
        assets: Vec::new(),
    }
}

async fn accept(control_plane: &ControlPlane) -> Session {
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
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start(&domain, &control_plane);

    let mut session = accept(&control_plane).await;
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
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start(&domain, &control_plane);
    let mut session = accept(&control_plane).await;
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Connected).await;

    type Change = fn(&mut Instance);
    let changes: [(&str, Change); 14] = [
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
        ("assets[0].slot: the function has no asset slot x", |i| {
            i.assets.push(Asset { slot: "x".into(), ..text("x") });
        }),
        ("assets[1].slot: text is used twice", |i| i.assets = vec![text("a"), text("b")]),
        ("assets[0].sha256: has 3 bytes instead of 32", |i| {
            i.assets.push(Asset { sha256: vec![1, 2, 3], ..text("a") });
        }),
        ("assets[0].size: is 0", |i| i.assets.push(text(""))),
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
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start(&domain, &control_plane);
    let mut session = accept(&control_plane).await;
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
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start(&domain, &control_plane);
    let mut session = accept(&control_plane).await;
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
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let address = control_plane.address();
    let function = Function::start(&domain, &control_plane);
    let mut session = accept(&control_plane).await;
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

    let control_plane = ControlPlane::start(address).await.unwrap();
    let mut session = accept(&control_plane).await;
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
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start_as::<Checked>(&domain, &control_plane);
    let mut session = accept(&control_plane).await;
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
            Loop {
                inputs: vec![input],
                outputs: vec![output],
                tables: vec![],
                assets: vec![],
                prepare: |_, _: &_, _: &_, _: &_| (),
                process: Failing,
            },
        )
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reports_a_failed_loop_before_it_ends() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start_as::<Failing>(&domain, &control_plane);
    let mut session = accept(&control_plane).await;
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

/// Adds the rows of its table to the bytes of the input.
struct Offsets(Table<proto::native::ix_testing_offset>);

impl Processor<proto::native::ix_testing_params, ()> for Offsets {
    fn process(&mut self, info: Info<proto::native::ix_testing_params, ()>) -> ix_core::Result<()> {
        let rows = info.tables.rows(self.0);
        for offset in 0..info.inputs[0].layout.size() {
            unsafe {
                let byte = *info.inputs[0].planes[0].add(offset);
                *info.outputs[0].planes[0].add(offset) = byte.wrapping_add(rows[offset % rows.len()].value as u8);
            }
        }
        Ok(())
    }
}

impl MediaFunction for Offsets {
    const NAME: &str = "testing-offsets";
    const VERSION: &str = "0";
    type Config = proto::Config;
    type Params = proto::Params;

    fn setup(
        config: &proto::native::ix_testing_config,
        setup: &mut Setup<proto::native::ix_testing_params>,
    ) -> ix_core::Result<()> {
        let input = setup.video_input("input", Location::Host, Accepts::Only(config.format))?;
        let output = setup.video_output("output", Location::Host, &config.format)?;
        let offsets = setup.table::<proto::Offset>("offsets", 4)?;
        setup.follow(
            input,
            Loop {
                inputs: vec![input],
                outputs: vec![output],
                tables: vec![offsets.id()],
                assets: vec![],
                prepare: |_, _: &_, _: &_, _: &_| (),
                process: Offsets(offsets),
            },
        )
    }
}

fn update(version: u64, snapshot: bool, rows: &[(u32, u32)]) -> TableUpdate {
    let rows = rows
        .iter()
        .map(|&(index, value)| Row {
            table: "offsets".into(),
            index,
            value: proto::Offset { value: Some(value) }.encode_to_vec(),
        })
        .collect();
    TableUpdate { version, time: 0, snapshot, more: false, rows }
}

async fn accept_watch(control_plane: &ControlPlane, revision: u64) -> Watch {
    let watch = timeout(Duration::from_secs(5), control_plane.accept_watch()).await.expect("the function calls");
    let request = &watch.request;
    assert_eq!((&*request.identity, &*request.instance, request.revision), ("test-0", "invert", revision));
    watch
}

/// Waits for the status of this version. Older versions are ignored.
async fn expect_tables(session: &mut Session, version: u64, state: table_status::State) -> TableStatus {
    loop {
        if let Message::Tables(status) = receive(session).await {
            assert!(status.version <= version, "{status:?}");
            if status.version == version {
                assert_eq!(status.state(), state, "{status:?}");
                return status;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn applies_table_updates() {
    use table_status::State::{Applied, Rejected};
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start_as::<Offsets>(&domain, &control_plane);
    let mut session = accept(&control_plane).await;
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Connected).await;

    write(&mut input, 1000, 1);
    let mut output = domain.open_flow(OUTPUT);
    let watch = accept_watch(&control_plane, 1).await;
    // There is no output from default rows.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(output.newest().unwrap(), None);
    watch.send(TableUpdate { more: true, ..update(1, true, &[(0, 10)]) }).await.unwrap();
    watch.send(update(1, true, &[(1, 20)])).await.unwrap();
    expect_tables(&mut session, 1, Applied).await;
    assert_eq!(read(&mut output, 1000), Some(11));
    write(&mut input, 1001, 1);
    assert_eq!(read(&mut output, 1001), Some(11));

    watch.send(update(2, false, &[(0, 30)])).await.unwrap();
    expect_tables(&mut session, 2, Applied).await;
    write(&mut input, 1002, 1);
    assert_eq!(read(&mut output, 1002), Some(31));

    watch.send(update(3, false, &[(0, 40), (3, 256)])).await.unwrap();
    let status = expect_tables(&mut session, 3, Rejected).await;
    assert_eq!(status.error, "offsets[3].value: 256 is above the maximum 255");
    write(&mut input, 1003, 1);
    assert_eq!(read(&mut output, 1003), Some(31));

    watch.send(TableUpdate { time: 1, ..update(4, false, &[(0, 40)]) }).await.unwrap();
    assert_eq!(expect_tables(&mut session, 4, Rejected).await.error, "time: only 0 is implemented");

    // Another schedule does not interrupt the updates.
    expect_applied(&mut session, 2, Instance { schedule: vec![params(0, 1)], ..instance() }).await;
    watch.send(update(5, false, &[(0, 50)])).await.unwrap();
    expect_tables(&mut session, 5, Applied).await;

    // The function calls again, and the snapshot replaces all rows.
    drop(watch);
    let watch = accept_watch(&control_plane, 2).await;
    write(&mut input, 1004, 1);
    assert_eq!(read(&mut output, 1004), Some(51));
    watch.send(update(6, true, &[(1, 1)])).await.unwrap();
    expect_tables(&mut session, 6, Applied).await;
    write(&mut input, 1005, 1);
    assert_eq!(read(&mut output, 1005), Some(1));

    // A new connection has a new call.
    drop(session);
    let mut session = accept(&control_plane).await;
    timeout(Duration::from_secs(5), watch.closed()).await.unwrap();
    let old = accept_watch(&control_plane, 2).await;

    // A new instance does not have the rows of the old one.
    old.send(update(7, true, &[(0, 60)])).await.unwrap();
    expect_tables(&mut session, 7, Applied).await;
    let mut desired = instance();
    desired.outputs[0].flow_id = OTHER.into();
    expect_applied(&mut session, 7, desired).await;
    timeout(Duration::from_secs(5), old.closed()).await.unwrap();
    let watch = accept_watch(&control_plane, 7).await;
    expect_input(&mut session, INPUT, State::Connected).await;
    watch.send(update(8, true, &[])).await.unwrap();
    expect_tables(&mut session, 8, Applied).await;
    write(&mut input, 1006, 1);
    assert_eq!(read(&mut domain.open_flow(OTHER), 1006), Some(1));

    expect_applied(&mut session, 8, None).await;
    timeout(Duration::from_secs(5), watch.closed()).await.unwrap();
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn opens_a_flow_during_frequent_table_updates() {
    let domain = Domain::new();
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start_as::<Offsets>(&domain, &control_plane);
    let mut session = accept(&control_plane).await;
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Opening).await;

    let watch = accept_watch(&control_plane, 1).await;
    let updates = tokio::spawn(async move {
        for version in 1.. {
            if watch.send(update(version, version == 1, &[(0, version as u32 % 256)])).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _input = domain.create_flow(INPUT);

    let start = Instant::now();
    let mut reports = 0;
    loop {
        match timeout(Duration::from_secs(2), session.receive()).await.unwrap().unwrap() {
            Message::Input(status) if status.state() == State::Connected => break,
            Message::Tables(_) => reports += 1,
            _ => {}
        }
        assert!(start.elapsed() < Duration::from_secs(2), "the flow was not opened");
    }
    // 100 ms between two reports, for the time before and after the flow was created.
    assert!(reports <= 25, "{reports}");
    function.stop().await;
    timeout(Duration::from_secs(5), updates).await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn ignores_updates_after_an_invalid_snapshot() {
    use table_status::State::{Applied, Rejected};
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start_as::<Offsets>(&domain, &control_plane);
    let mut session = accept(&control_plane).await;
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Connected).await;
    let watch = accept_watch(&control_plane, 1).await;
    watch.send(update(1, true, &[(0, 10)])).await.unwrap();
    expect_tables(&mut session, 1, Applied).await;

    watch.send(update(2, true, &[(1, 256)])).await.unwrap();
    watch.send(update(3, false, &[(0, 30)])).await.unwrap();
    watch.send(update(4, true, &[(1, 256)])).await.unwrap();
    expect_tables(&mut session, 2, Rejected).await;
    // There is no status for the update 3.
    let Message::Tables(status) = receive(&mut session).await else { panic!("the message is not a table status") };
    assert_eq!((status.version, status.state()), (4, Rejected));
    write(&mut input, 1000, 1);
    let mut output = domain.open_flow(OUTPUT);
    assert_eq!(read(&mut output, 1000), Some(11));

    watch.send(update(5, true, &[])).await.unwrap();
    expect_tables(&mut session, 5, Applied).await;
    write(&mut input, 1001, 1);
    assert_eq!(read(&mut output, 1001), Some(1));
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn calls_again_after_wrong_update_messages() {
    let domain = Domain::new();
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start_as::<Offsets>(&domain, &control_plane);
    let mut session = accept(&control_plane).await;
    expect_applied(&mut session, 1, instance()).await;

    let part = |version, snapshot| TableUpdate { more: true, ..update(version, snapshot, &[(0, 1)]) };
    for messages in [
        vec![update(1, false, &[(0, 1)])],
        vec![part(2, true), update(3, true, &[])],
        vec![part(4, true), update(4, false, &[])],
        vec![part(5, true)],
    ] {
        let watch = accept_watch(&control_plane, 1).await;
        let ends = messages.len() == 1 && messages[0].more;
        for message in messages {
            watch.send(message).await.unwrap();
        }
        // The last case ends the stream in an update.
        if !ends {
            timeout(Duration::from_secs(5), watch.closed()).await.unwrap();
        }
    }
    let watch = accept_watch(&control_plane, 1).await;
    watch.send(update(6, true, &[])).await.unwrap();
    // No other version was applied.
    loop {
        if let Message::Tables(status) = receive(&mut session).await {
            assert_eq!((status.version, status.state()), (6, table_status::State::Applied));
            break;
        }
    }
    function.stop().await;
}

/// Blocks the opening of a flow with a pipe in the place of its definition.
struct BlockedFlow {
    definition: std::path::PathBuf,
    saved: std::path::PathBuf,
}

impl BlockedFlow {
    fn new(domain: &Domain, id: &str) -> Self {
        let directory = domain.path().join(format!("{id}.mxl-flow"));
        let (definition, saved) = (directory.join("flow_def.json"), directory.join("saved.json"));
        std::fs::rename(&definition, &saved).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(&definition).status().unwrap().success());
        Self { definition, saved }
    }

    /// Waits until the function reads the definition. Dropping the result lets it continue.
    async fn reached(&self) -> std::fs::File {
        let path = self.definition.clone();
        let open = tokio::task::spawn_blocking(move || std::fs::File::options().write(true).open(path));
        timeout(Duration::from_secs(5), open).await.expect("the function opens the flow").unwrap().unwrap()
    }

    fn release(self, mut pipe: std::fs::File) {
        let definition = std::fs::read(&self.saved).unwrap();
        // The next reader gets the file.
        std::fs::rename(&self.saved, &self.definition).unwrap();
        std::io::Write::write_all(&mut pipe, &definition).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn opening_a_flow_does_not_delay_anything_else() {
    const LIMIT: Duration = Duration::from_secs(1);
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let mut other = domain.create_flow(OTHER);
    let blocked = BlockedFlow::new(&domain, OTHER);
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start_as::<Offsets>(&domain, &control_plane);
    let mut session = accept(&control_plane).await;
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Connected).await;
    let watch = accept_watch(&control_plane, 1).await;
    watch.send(update(1, true, &[])).await.unwrap();
    expect_tables(&mut session, 1, table_status::State::Applied).await;

    let to_other = |time| Instance {
        connections: vec![Connection { input: "input".into(), flow_id: OTHER.into() }],
        schedule: vec![params(time, 0)],
        ..instance()
    };
    timeout(LIMIT, expect_applied(&mut session, 2, to_other(0))).await.unwrap();
    let pipe = blocked.reached().await;

    // The flow is being opened now.
    timeout(LIMIT, expect_applied(&mut session, 3, to_other(1))).await.unwrap();
    watch.send(update(2, false, &[(0, 5)])).await.unwrap();
    timeout(LIMIT, expect_tables(&mut session, 2, table_status::State::Applied)).await.unwrap();
    write(&mut input, 1000, 1);
    let mut output = domain.open_flow(OUTPUT);
    assert_eq!(read(&mut output, 1000), Some(6));

    // The input goes back to its first flow before the other one is open.
    timeout(LIMIT, expect_applied(&mut session, 4, instance())).await.unwrap();
    blocked.release(pipe);
    expect_input(&mut session, INPUT, State::Connected).await;
    write(&mut other, 1001, 50);
    write(&mut input, 1001, 2);
    assert_eq!(read(&mut output, 1001), Some(7));

    // Now it can be opened.
    expect_applied(&mut session, 5, to_other(0)).await;
    expect_input(&mut session, OTHER, State::Connected).await;
    write(&mut other, 1002, 50);
    assert_eq!(read(&mut output, 1002), Some(55));
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_flow_does_not_keep_an_old_instance_or_the_process() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let _other = domain.create_flow(OTHER);
    let blocked = BlockedFlow::new(&domain, OTHER);
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start(&domain, &control_plane);
    let mut session = accept(&control_plane).await;
    let mut desired = instance();
    desired.connections[0].flow_id = OTHER.into();
    expect_applied(&mut session, 1, desired.clone()).await;
    let pipe = blocked.reached().await;

    // The result for the old instance is not used for the new one.
    expect_applied(&mut session, 2, Instance { name: "new".into(), ..instance() }).await;
    blocked.release(pipe);
    expect_input(&mut session, INPUT, State::Connected).await;
    write(&mut input, 1000, 1);
    assert_eq!(read(&mut domain.open_flow(OUTPUT), 1000), Some(!1));

    let blocked = BlockedFlow::new(&domain, OTHER);
    expect_applied(&mut session, 3, desired).await;
    let pipe = blocked.reached().await;
    function.stop().await;
    blocked.release(pipe);
}

/// Adds the first byte of the asset `pattern` and the length of the asset `text` to the input.
struct AddAssets {
    pattern: AssetSlot<Raw<proto::native::ix_testing_pattern>>,
    text: AssetSlot<String>,
}

impl Processor<proto::native::ix_testing_params, ()> for AddAssets {
    fn process(&mut self, info: Info<proto::native::ix_testing_params, ()>) -> ix_core::Result<()> {
        let pattern = info.assets.get(self.pattern).expect("the pattern is required");
        assert_eq!(pattern.data().len() as u32, pattern.info.width * pattern.info.height);
        let sum = pattern.data()[0] + info.assets.get(self.text).map_or(0, |text| text.len() as u8);
        for offset in 0..info.inputs[0].layout.size() {
            unsafe {
                *info.outputs[0].planes[0].add(offset) = (*info.inputs[0].planes[0].add(offset)).wrapping_add(sum)
            };
        }
        Ok(())
    }
}

struct WithAssets;

impl MediaFunction for WithAssets {
    const NAME: &str = "testing-assets";
    const VERSION: &str = "0";
    type Config = proto::Config;
    type Params = proto::Params;

    fn setup(
        config: &proto::native::ix_testing_config,
        setup: &mut Setup<proto::native::ix_testing_params>,
    ) -> ix_core::Result<()> {
        let input = setup.video_input("input", Location::Host, Accepts::Only(config.format))?;
        let output = setup.video_output("output", Location::Host, &config.format)?;
        let pattern = setup.asset::<proto::Pattern>("pattern", Location::Host, 1 << 22, Need::Required, |info| {
            u64::from(info.width) * u64::from(info.height)
        })?;
        let text = setup.asset_object("text", 100, Need::Optional, |data| {
            String::from_utf8(data.into()).map_err(|error| InvalidField::new("text", error.to_string()))
        })?;
        setup.follow(
            input,
            Loop {
                inputs: vec![input],
                outputs: vec![output],
                tables: vec![],
                assets: vec![pattern.id(), text.id()],
                prepare: |_, _: &_, _: &_, _: &_| (),
                process: AddAssets { pattern, text },
            },
        )
    }
}

fn asset(slot: &str, data: &[u8]) -> Asset {
    Asset { slot: slot.into(), sha256: Sha256::digest(data).to_vec(), size: data.len() as u64, info: None }
}

fn text(data: &str) -> Asset {
    asset("text", data.as_bytes())
}

/// An asset with one row.
fn pattern(data: &[u8]) -> Asset {
    let info = proto::Pattern { width: Some(data.len() as u32), height: Some(1) };
    Asset { info: Some(to_any(&info)), ..asset("pattern", data) }
}

fn with_assets(assets: &[&Asset]) -> Instance {
    Instance { assets: assets.iter().copied().cloned().collect(), ..instance() }
}

/// Sends a state and checks that it is applied. Returns the assets that the function reports before the result.
async fn apply_assets(session: &mut Session, revision: u64, instance: Instance) -> Vec<(Vec<u8>, asset_status::State)> {
    session.send(DesiredState { revision, instance: Some(instance) }).await.unwrap();
    let mut assets = Vec::new();
    loop {
        match receive(session).await {
            Message::Asset(status) => assets.push((status.sha256.clone(), status.state())),
            Message::Result(result) => {
                assert_eq!((result.revision, result.outcome()), (revision, Outcome::Applied), "{result:?}");
                return assets;
            }
            _ => {}
        }
    }
}

/// Waits for the next call and checks which asset it gets.
async fn accept_fetch(control_plane: &ControlPlane, asset: &Asset) -> Fetch {
    let fetch = timeout(Duration::from_secs(5), control_plane.accept_fetch()).await.expect("the function calls");
    assert_eq!((&*fetch.request.identity, &fetch.request.sha256), ("test-0", &asset.sha256));
    fetch
}

/// Waits for the next status of an asset.
async fn expect_asset(session: &mut Session, asset: &Asset, state: asset_status::State) -> AssetStatus {
    loop {
        if let Message::Asset(status) = receive(session).await {
            assert_eq!(
                (&status.slot, &status.sha256, status.state()),
                (&asset.slot, &asset.sha256, state),
                "{status:?}"
            );
            return status;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn loads_assets() {
    use asset_status::State::{Active, Loading};
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start_as::<WithAssets>(&domain, &control_plane);
    let mut session = accept(&control_plane).await;

    // Several chunks.
    let data: Vec<u8> = (0..3 << 20).map(|index| (index % 251) as u8 + 5).collect();
    let info = proto::Pattern { width: Some(2048), height: Some(1536) };
    let large = Asset { info: Some(to_any(&info)), ..asset("pattern", &data) };
    let assets = apply_assets(&mut session, 1, with_assets(&[&large])).await;
    assert_eq!(assets, [(large.sha256.clone(), Loading)]);
    expect_input(&mut session, INPUT, State::Connected).await;
    write(&mut input, 1000, 1);
    let mut output = domain.open_flow(OUTPUT);
    // There is no output without the required asset.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(output.newest().unwrap(), None);
    accept_fetch(&control_plane, &large).await.send_all(&data).await.unwrap();
    expect_asset(&mut session, &large, Active).await;
    assert_eq!(read(&mut output, 1000), Some(6));

    // Another state does not load the asset again, and the loop runs during a transfer.
    let assets = apply_assets(&mut session, 2, with_assets(&[&text("abc"), &large])).await;
    assert_eq!(assets, [(text("abc").sha256.clone(), Loading)]);
    let fetch = accept_fetch(&control_plane, &text("abc")).await;
    write(&mut input, 1001, 1);
    assert_eq!(read(&mut output, 1001), Some(6));
    fetch.send_all(b"abc").await.unwrap();
    expect_asset(&mut session, &text("abc"), Active).await;
    write(&mut input, 1002, 1);
    assert_eq!(read(&mut output, 1002), Some(9));

    // The same data with another description is another asset.
    let info = proto::Pattern { width: Some(1536), height: Some(2048) };
    let turned = Asset { info: Some(to_any(&info)), ..large.clone() };
    let assets = apply_assets(&mut session, 3, with_assets(&[&turned])).await;
    assert_eq!(assets, [(turned.sha256.clone(), Loading)]);
    accept_fetch(&control_plane, &turned).await.send_all(&data).await.unwrap();
    expect_asset(&mut session, &turned, Active).await;
    // The slot of the text is empty now.
    write(&mut input, 1003, 1);
    assert_eq!(read(&mut output, 1003), Some(6));

    // A new connection gets the states, and the assets stay loaded.
    drop(session);
    let mut session = accept(&control_plane).await;
    expect_asset(&mut session, &turned, Active).await;
    expect_applied(&mut session, 4, with_assets(&[&turned])).await;

    // A new instance loads them again.
    let renamed = Instance { name: "renamed".into(), ..with_assets(&[&turned]) };
    drop(output);
    let assets = apply_assets(&mut session, 5, renamed).await;
    assert_eq!(assets, [(turned.sha256.clone(), Loading)]);
    accept_fetch(&control_plane, &turned).await.send_all(&data).await.unwrap();
    expect_asset(&mut session, &turned, Active).await;
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tries_again_after_a_failed_transfer() {
    use asset_status::State::{Active, Failed, Loading, Rejected};
    let domain = Domain::new();
    let _input = domain.create_flow(INPUT);
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start_as::<WithAssets>(&domain, &control_plane);
    let mut session = accept(&control_plane).await;
    let first = text("abc");
    let assets = apply_assets(&mut session, 1, with_assets(&[&first])).await;
    assert_eq!(assets, [(first.sha256.clone(), Loading)]);

    accept_fetch(&control_plane, &first).await.fail(Status::not_found("test")).await.unwrap();
    let status = expect_asset(&mut session, &first, Failed).await;
    assert!(status.error.contains("test"), "{}", status.error);
    for (data, error) in [
        (&b"ab"[..], "the data has 2 bytes instead of 3"),
        (b"abcd", "the data has more than 3 bytes"),
        (b"xyz", "the data has another SHA-256"),
    ] {
        accept_fetch(&control_plane, &first).await.send_all(data).await.unwrap();
        assert_eq!(expect_asset(&mut session, &first, Failed).await.error, error);
    }

    // Another asset is loaded while the first one waits for its next attempt.
    let wrong = pattern(&[1]);
    let both = with_assets(&[&first, &wrong]);
    let assets = apply_assets(&mut session, 2, both).await;
    assert_eq!(assets, [(wrong.sha256.clone(), Loading)]);
    accept_fetch(&control_plane, &wrong).await.send_all(&[1]).await.unwrap();
    expect_asset(&mut session, &wrong, Active).await;
    let start = Instant::now();
    accept_fetch(&control_plane, &first).await.send_all(b"abc").await.unwrap();
    assert!(start.elapsed() > Duration::from_millis(500), "the delay increases");
    expect_asset(&mut session, &first, Active).await;

    // Data that the function cannot use is not loaded again, and the slot keeps its asset.
    let invalid = asset("text", &[0xff]);
    let assets = apply_assets(&mut session, 3, with_assets(&[&invalid, &wrong])).await;
    assert_eq!(assets, [(invalid.sha256.clone(), Loading)]);
    accept_fetch(&control_plane, &invalid).await.send_all(&[0xff]).await.unwrap();
    let status = expect_asset(&mut session, &invalid, Rejected).await;
    assert!(status.error.starts_with("text: "), "{}", status.error);
    assert!(timeout(Duration::from_millis(300), control_plane.accept_fetch()).await.is_err());
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn completes_a_transfer_if_the_asset_is_replaced() {
    use asset_status::State::{Active, Loading};
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start_as::<WithAssets>(&domain, &control_plane);
    let mut session = accept(&control_plane).await;
    let [one, two, three] = [pattern(&[1, 0]), pattern(&[2, 0]), pattern(&[3, 0])];
    let assets = apply_assets(&mut session, 1, with_assets(&[&one])).await;
    assert_eq!(assets, [(one.sha256.clone(), Loading)]);
    let fetch = accept_fetch(&control_plane, &one).await;
    fetch.send(&[1]).await.unwrap();
    let assets = apply_assets(&mut session, 2, with_assets(&[&two])).await;
    assert_eq!(assets, [(two.sha256.clone(), Loading)]);
    expect_applied(&mut session, 3, with_assets(&[&three])).await;
    write(&mut input, 1000, 0);
    fetch.send_all(&[0]).await.unwrap();
    // The first asset is used until the newest one is loaded, and the second one is not loaded.
    let mut output = domain.open_flow(OUTPUT);
    let fetch = accept_fetch(&control_plane, &three).await;
    assert_eq!(read(&mut output, 1000), Some(1));

    // The input can be connected later than this, so there is only one status for this asset.
    fetch.send_all(&[3, 0]).await.unwrap();
    expect_asset(&mut session, &three, Active).await;
    write(&mut input, 1001, 0);
    assert_eq!(read(&mut output, 1001), Some(3));

    // The slot has the asset of the new state already, so the transfer is cancelled.
    let assets = apply_assets(&mut session, 4, with_assets(&[&one])).await;
    assert_eq!(assets, [(one.sha256.clone(), Loading)]);
    let fetch = accept_fetch(&control_plane, &one).await;
    let assets = apply_assets(&mut session, 5, with_assets(&[&three])).await;
    assert_eq!(assets, [(three.sha256.clone(), Active)]);
    timeout(Duration::from_secs(5), fetch.closed()).await.unwrap();

    // A transfer is also cancelled if the slot is not in the state anymore, or the instance ends.
    for (revision, next) in [(6, Some(with_assets(&[]))), (8, None)] {
        let assets = apply_assets(&mut session, revision, with_assets(&[&two])).await;
        assert_eq!(assets, [(two.sha256.clone(), Loading)]);
        let fetch = accept_fetch(&control_plane, &two).await;
        expect_applied(&mut session, revision + 1, next).await;
        timeout(Duration::from_secs(5), fetch.closed()).await.unwrap();
    }

    // The process does not wait for a transfer.
    expect_applied(&mut session, 10, with_assets(&[&two])).await;
    let _fetch = accept_fetch(&control_plane, &two).await;
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn checks_assets_before_the_transfer() {
    let domain = Domain::new();
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let function = Function::start_as::<WithAssets>(&domain, &control_plane);
    let mut session = accept(&control_plane).await;
    let cases = [
        (Asset { slot: "x".into(), ..text("a") }, "assets[0].slot: the function has no asset slot x"),
        (text(&"a".repeat(101)), "assets[0].size: 101 is above the maximum 100 of the slot"),
        (asset("pattern", &[1]), "assets[0].info: is missing"),
        (Asset { size: 3, ..pattern(&[1]) }, "assets[0].size: 3 bytes do not match the description, which needs 1"),
        (pattern(&[0; 2049]), "assets[0].info.width: 2049 is above the maximum 2048"),
    ];
    // The slots are only known when there is an instance.
    let result = apply(&mut session, 1, with_assets(&[&cases[0].0])).await;
    assert_eq!((result.outcome(), &*result.instance, &*result.error), (Outcome::Failed, "", cases[0].1));
    expect_applied(&mut session, 2, instance()).await;
    for (revision, (asset, error)) in (3..).zip(cases) {
        let result = apply(&mut session, revision, with_assets(&[&asset])).await;
        assert_eq!((result.outcome(), &*result.instance, &*result.error), (Outcome::Rejected, "invert", error));
    }
    function.stop().await;
}
