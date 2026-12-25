//! Sends one state to each function and writes the answers to the log.
//!
//!     mock-control-plane <address> [--assets=<directory>] <identity>=<state>...
//!
//! All rows of tables have their defaults.
//!
//! The files in the directory are the data of the assets. A state has the SHA-256 of a file in Base64.
//!
//! A state is JSON text, or `@` and the path of a file with it. SIGTERM ends the program.

use std::{
    collections::HashMap,
    error::Error,
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use ix_control::v1::{DesiredState, TableUpdate};
use mock_control_plane::{ControlPlane, Fetch, Session, Watch, state_from_json};
use sha2::{Digest, Sha256};
use tokio::signal::unix::{SignalKind, signal};
use tonic::Status;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

struct Arguments {
    address: SocketAddr,
    /// The key is the identity.
    states: HashMap<String, DesiredState>,
    /// The key is the SHA-256.
    assets: HashMap<Vec<u8>, PathBuf>,
}

impl Arguments {
    fn read(mut arguments: impl Iterator<Item = String>) -> Result<Self> {
        let address = arguments
            .next()
            .ok_or("usage: mock-control-plane <address> [--assets=<directory>] <identity>=<state>...")?
            .parse()?;
        let mut states = HashMap::new();
        let mut assets = HashMap::new();
        for argument in arguments {
            if let Some(directory) = argument.strip_prefix("--assets=") {
                assets.extend(read_assets(directory)?);
            } else {
                let (identity, state) = argument.split_once('=').ok_or("an argument has no =")?;
                let state = read_state(state).map_err(|error| format!("the state of {identity}: {error}"))?;
                states.insert(identity.to_owned(), state);
            }
        }
        Ok(Self { address, states, assets })
    }
}

fn read_assets(directory: &str) -> Result<HashMap<Vec<u8>, PathBuf>> {
    let mut assets = HashMap::new();
    for entry in std::fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_file() {
            assets.insert(Sha256::digest(std::fs::read(&path)?).to_vec(), path);
        }
    }
    Ok(assets)
}

fn read_state(argument: &str) -> Result<DesiredState> {
    match argument.strip_prefix('@') {
        Some(path) => state_from_json(&std::fs::read_to_string(path)?),
        None => state_from_json(argument),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let _logging = ix_logging::init();
    let Arguments { address, states, assets } = Arguments::read(std::env::args().skip(1))?;
    let (states, assets) = (Arc::new(states), Arc::new(assets));

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let control_plane = ControlPlane::start(address).await?;
    tracing::info!("listening on {}", control_plane.address());
    loop {
        tokio::select! {
            _ = terminate.recv() => return Ok(()),
            _ = interrupt.recv() => return Ok(()),
            session = control_plane.accept() => {
                tokio::spawn(serve(session, states.clone()));
            }
            watch = control_plane.accept_watch() => {
                tokio::spawn(send_defaults(watch));
            }
            fetch = control_plane.accept_fetch() => {
                tokio::spawn(send_asset(fetch, assets.clone()));
            }
        }
    }
}

async fn send_defaults(watch: Watch) {
    tracing::info!("{:?}", watch.request);
    // Versions must increase, also after a restart of this program.
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let snapshot = TableUpdate { version: now.as_nanos() as u64, snapshot: true, ..TableUpdate::default() };
    if watch.send(snapshot).await.is_ok() {
        watch.closed().await;
    }
}

async fn send_asset(fetch: Fetch, assets: Arc<HashMap<Vec<u8>, PathBuf>>) {
    let identity = fetch.request.identity.clone();
    let result = match assets.get(&fetch.request.sha256).map(std::fs::read) {
        Some(Ok(data)) => fetch.send_all(&data).await,
        Some(Err(error)) => fetch.fail(Status::internal(error.to_string())).await,
        None => fetch.fail(Status::not_found("there is no file with this SHA-256")).await,
    };
    if let Err(status) = result {
        tracing::warn!("{identity}: {status}");
    }
}

async fn serve(mut session: Session, states: Arc<HashMap<String, DesiredState>>) {
    let identity = session.registration.identity.clone();
    tracing::info!("{identity}: {:?}", session.registration);
    let state = states.get(&identity).cloned().unwrap_or_else(|| {
        tracing::warn!("{identity}: there is no state for this identity");
        DesiredState::default()
    });
    if session.send(state).await.is_ok() {
        while let Some(message) = session.receive().await {
            tracing::info!("{identity}: {message:?}");
        }
    }
    tracing::info!("{identity}: disconnected");
}
