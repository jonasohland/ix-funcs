use std::{net::SocketAddr, pin::Pin, time::Duration};

use ix_control::v1::{
    Asset, Connection, DesiredState, InputStatus, Instance, OutputFlow, Result as Applied, ScheduledParams,
    function_message::Message, input_status::State, result::Outcome,
};
use ix_core::MediaFunction;
use ix_function_testing::{asset, scheduled_params, to_any};
use ix_management::{Error, Settings, serve};
use ix_testing::{Domain, format, proto};
use mock_control_plane::{ControlPlane, Session};
use tokio::{sync::oneshot, task::JoinHandle, time::timeout};

pub const INPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1b01";
pub const OTHER: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1b02";
pub const OUTPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1b03";
pub const LOCALHOST: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0);

pub struct Function {
    stop: oneshot::Sender<()>,
    pub task: JoinHandle<Result<(), Error>>,
}

impl Function {
    pub async fn stop(self) {
        let _ = self.stop.send(());
        timeout(Duration::from_secs(5), self.task).await.unwrap().unwrap().unwrap();
    }
}

/// Starts a control plane and a function, and waits until the function is connected.
pub async fn start<F: MediaFunction>(domain: &Domain) -> (ControlPlane, Function, Session) {
    start_with(domain, |settings, stop| tokio::spawn(serve::<F>(settings, stop))).await
}

pub type Stop = Pin<Box<dyn Future<Output = ()> + Send>>;

pub async fn start_with(
    domain: &Domain,
    spawn: impl FnOnce(Settings, Stop) -> JoinHandle<Result<(), Error>>,
) -> (ControlPlane, Function, Session) {
    let control_plane = ControlPlane::start(LOCALHOST).await.unwrap();
    let (stop, stopped) = oneshot::channel();
    let settings = settings(domain, format!("http://{}", control_plane.address()));
    let task = spawn(settings, Box::pin(async { stopped.await.unwrap_or_default() }));
    let session = accept(&control_plane).await;
    (control_plane, Function { stop, task }, session)
}

pub fn settings(domain: &Domain, control_plane: String) -> Settings {
    Settings { control_plane, identity: "test-0".into(), domain: domain.path().into(), gpu: None }
}

pub fn params(time: u64, offset: u32) -> ScheduledParams {
    scheduled_params(time, &proto::Params { offset: Some(offset) })
}

pub fn instance() -> Instance {
    Instance {
        name: "invert".into(),
        outputs: vec![OutputFlow { output: "output".into(), flow_id: OUTPUT.into() }],
        config: Some(to_any(&proto::Config { format: Some(format()) })),
        connections: vec![Connection { input: "input".into(), flow_id: INPUT.into() }],
        schedule: vec![params(0, 0)],
        assets: Vec::new(),
        deadline_offset: 0,
    }
}

pub async fn accept(control_plane: &ControlPlane) -> Session {
    timeout(Duration::from_secs(5), control_plane.accept()).await.expect("the function connects")
}

pub async fn receive(session: &mut Session) -> Message {
    timeout(Duration::from_secs(5), session.receive()).await.expect("there is a message").expect("it is connected")
}

/// Sends a state and returns the result. The states of the inputs are ignored.
pub async fn apply(session: &mut Session, revision: u64, instance: impl Into<Option<Instance>>) -> Applied {
    session.send(DesiredState { revision, instance: instance.into() }).await.unwrap();
    loop {
        if let Message::Result(result) = receive(session).await {
            assert_eq!(result.revision, revision);
            return result;
        }
    }
}

pub async fn expect_applied(session: &mut Session, revision: u64, instance: impl Into<Option<Instance>>) {
    let result = apply(session, revision, instance).await;
    assert_eq!(result.outcome(), Outcome::Applied, "{result:?}");
}

/// Waits until the input has this state.
pub async fn expect_input(session: &mut Session, flow_id: &str, state: State) -> InputStatus {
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

pub fn text(data: &str) -> Asset {
    asset("text", data.as_bytes())
}
