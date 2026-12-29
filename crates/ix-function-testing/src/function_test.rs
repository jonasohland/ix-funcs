use std::time::Duration;

use ix_control::v1::{
    AssetStatus, DesiredState, Instance, Result as Applied, Row, TableStatus, TableUpdate, asset_status,
    function_message::Message, input_status, output_status, result::Outcome, table_status,
};
use ix_core::MediaFunction;
use ix_management::{DynamicFunction, Error, Settings, serve, serve_dynamic};
use ix_testing::Domain;
use mock_control_plane::{ControlPlane, Fetch, Session, Watch};
use tokio::{task::JoinHandle, time::timeout};

use crate::asset;

pub struct FunctionTest {
    control_plane: ControlPlane,
    session: Session,
    /// Requests for assets that were not answered yet.
    fetches: Vec<Fetch>,
    function: JoinHandle<Result<(), Error>>,
}

impl Drop for FunctionTest {
    fn drop(&mut self) {
        self.function.abort();
    }
}

async fn within<T>(future: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(10), future).await.expect("the function answers in time")
}

impl FunctionTest {
    pub async fn start<F: MediaFunction>(domain: &Domain) -> Self {
        Self::start_with(domain, |settings| tokio::spawn(serve::<F>(settings, std::future::pending()))).await
    }

    pub async fn start_dynamic<F: DynamicFunction>(domain: &Domain) -> Self {
        Self::start_with(domain, |settings| tokio::spawn(serve_dynamic::<F>(settings, std::future::pending()))).await
    }

    async fn start_with(domain: &Domain, start: impl FnOnce(Settings) -> JoinHandle<Result<(), Error>>) -> Self {
        let control_plane = ControlPlane::start("127.0.0.1:0".parse().unwrap()).await.unwrap();
        let settings = Settings {
            control_plane: format!("http://{}", control_plane.address()),
            identity: "test-0".into(),
            domain: domain.path().into(),
            gpu: None,
        };
        let function = start(settings);
        let session = within(control_plane.accept()).await;
        Self { control_plane, session, fetches: Vec::new(), function }
    }

    /// Returns the first message for which `select` returns a value.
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

    pub async fn apply(&mut self, revision: u64, instance: Instance) -> Applied {
        self.session.send(DesiredState { revision, instance: Some(instance) }).await.unwrap();
        self.receive(|message| match message {
            Message::Result(result) if result.revision == revision => Some(result),
            _ => None,
        })
        .await
    }

    pub async fn expect_applied(&mut self, revision: u64, instance: Instance) {
        let result = self.apply(revision, instance).await;
        assert_eq!(result.outcome(), Outcome::Applied, "{result:?}");
    }

    pub async fn expect_connected_input(&mut self) {
        self.expect_input(input_status::State::Connected).await;
    }

    /// Waits until an input has this state.
    pub async fn expect_input(&mut self, state: input_status::State) {
        self.receive(|message| match message {
            Message::Input(status) => (status.state() == state).then_some(()),
            _ => None,
        })
        .await;
    }

    /// Waits until the output with this name has this state, and returns its error.
    pub async fn expect_output(&mut self, name: &str, state: output_status::State) -> String {
        self.receive(|message| match message {
            Message::Output(status) => (status.output == name && status.state() == state).then_some(status.error),
            _ => None,
        })
        .await
    }

    pub async fn accept_watch(&self) -> Watch {
        within(self.control_plane.accept_watch()).await
    }

    pub async fn update(&mut self, watch: &Watch, version: u64, snapshot: bool, rows: Vec<Row>) -> TableStatus {
        watch.send(TableUpdate { version, time: 0, snapshot, more: false, rows }).await.unwrap();
        self.receive(|message| match message {
            Message::Tables(status) if status.version == version => Some(status),
            _ => None,
        })
        .await
    }

    pub async fn expect_update(&mut self, watch: &Watch, version: u64, snapshot: bool, rows: Vec<Row>) {
        let status = self.update(watch, version, snapshot, rows).await;
        assert_eq!(status.state(), table_status::State::Applied, "{status:?}");
    }

    /// Waits until the function requests the data. It can request several assets in any order.
    async fn accept_fetch(&mut self, sha256: &[u8]) -> Fetch {
        loop {
            if let Some(index) = self.fetches.iter().position(|fetch| fetch.request.sha256 == sha256) {
                return self.fetches.remove(index);
            }
            self.fetches.push(within(self.control_plane.accept_fetch()).await);
        }
    }

    /// Sends the data when the function requests it, and returns the last state of the asset.
    pub async fn load(&mut self, slot: &str, data: &[u8]) -> AssetStatus {
        let sha256 = asset(slot, data).sha256;
        self.accept_fetch(&sha256).await.send_all(data).await.unwrap();
        self.receive(|message| match message {
            Message::Asset(status)
                if status.slot == slot && status.sha256 == sha256 && status.state() != asset_status::State::Loading =>
            {
                Some(status)
            }
            _ => None,
        })
        .await
    }

    pub async fn expect_loaded(&mut self, slot: &str, data: &[u8]) {
        let status = self.load(slot, data).await;
        assert_eq!(status.state(), asset_status::State::Active, "{status:?}");
    }
}
