//! Sends states to each function and writes the answers to the log.
//!
//!     mock-control-plane <address> [--assets=<directory>] <identity>=<states>...
//!
//! The files in the directory are the data of the assets. A state has the SHA-256 of a file in Base64.
//!
//! The states are JSON text, or `@` and the path of a file with it. The text has one state, or a list
//! of steps that are sent at a time after the start of this program:
//!
//!     [{"after": 0, "state": {...}}, {"after": 5, "state": {...}}]
//!
//! A step can also change rows of tables, with or without a state. The value is the complete row:
//!
//!     {"after": 5, "rows": [{"table": "sources", "index": 0, "value": {"@type": "...", "label": "A"}}]}
//!
//! A function gets a snapshot with the newest rows when it calls Watch, and then only the rows of each
//! later step. Rows that are in no step have their defaults. The rows belong to the identity, so they stay
//! the same if a state has another instance.
//!
//! The TAI time of a schedule entry can be relative to the start, for example `"time": "+7.5"`. A
//! function that connects later gets the newest state. SIGTERM ends the program.

use std::{collections::HashMap, error::Error, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use ix_control::v1::DesiredState;
use mock_control_plane::{ControlPlane, Fetch, Session, Step, Watch, steps_from_json};
use sha2::{Digest, Sha256};
use tokio::{
    signal::unix::{SignalKind, signal},
    time::{Instant, sleep_until},
};
use tonic::Status;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

struct Arguments {
    address: SocketAddr,
    /// The key is the identity.
    steps: HashMap<String, Vec<Step>>,
    /// The key is the SHA-256.
    assets: HashMap<Vec<u8>, PathBuf>,
}

impl Arguments {
    /// `start` is the TAI time of the start in nanoseconds.
    fn read(mut arguments: impl Iterator<Item = String>, start: u64) -> Result<Self> {
        let address = arguments
            .next()
            .ok_or("usage: mock-control-plane <address> [--assets=<directory>] <identity>=<states>...")?
            .parse()?;
        let mut steps = HashMap::new();
        let mut assets = HashMap::new();
        for argument in arguments {
            if let Some(directory) = argument.strip_prefix("--assets=") {
                assets.extend(read_assets(directory)?);
            } else {
                let (identity, states) = argument.split_once('=').ok_or("an argument has no =")?;
                let states = read_steps(states, start).map_err(|error| format!("the states of {identity}: {error}"))?;
                steps.insert(identity.to_owned(), states);
            }
        }
        Ok(Self { address, steps, assets })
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

fn read_steps(argument: &str, start: u64) -> Result<Vec<Step>> {
    match argument.strip_prefix('@') {
        Some(path) => steps_from_json(&std::fs::read_to_string(path)?, start),
        None => steps_from_json(argument, start),
    }
}

/// The current TAI time in nanoseconds.
fn tai_time() -> Result<u64> {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    if unsafe { libc::clock_gettime(libc::CLOCK_TAI, &mut time) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(Duration::new(time.tv_sec.try_into()?, time.tv_nsec.try_into()?).as_nanos() as u64)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let _logging = ix_logging::init();
    let start = Instant::now();
    let Arguments { address, steps, assets } = Arguments::read(std::env::args().skip(1), tai_time()?)?;
    let (steps, assets) = (Arc::new(steps), Arc::new(assets));

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let control_plane = ControlPlane::start(address).await?;
    tracing::info!("listening on {}", control_plane.address());
    loop {
        tokio::select! {
            _ = terminate.recv() => return Ok(()),
            _ = interrupt.recv() => return Ok(()),
            session = control_plane.accept() => {
                tokio::spawn(serve(session, steps.clone(), start));
            }
            watch = control_plane.accept_watch() => {
                tokio::spawn(send_rows(watch, steps.clone(), start));
            }
            fetch = control_plane.accept_fetch() => {
                tokio::spawn(send_asset(fetch, assets.clone()));
            }
        }
    }
}

async fn send_rows(watch: Watch, steps: Arc<HashMap<String, Vec<Step>>>, start: Instant) {
    tracing::info!("{:?}", watch.request);
    let identity = &watch.request.identity;
    let steps = steps.get(identity).map_or(&[][..], Vec::as_slice);
    if let Err(status) = watch.send_rows(steps, start).await {
        tracing::warn!("{identity}: {status}");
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

async fn serve(mut session: Session, steps: Arc<HashMap<String, Vec<Step>>>, start: Instant) {
    let identity = session.registration.identity.clone();
    tracing::info!("{identity}: {:?}", session.registration);
    let states: Vec<(Duration, DesiredState)> = match steps.get(&identity) {
        Some(steps) => steps.iter().filter_map(|step| Some((step.after, step.state.clone()?))).collect(),
        None => {
            tracing::warn!("{identity}: there is no state for this identity");
            vec![(Duration::ZERO, DesiredState::default())]
        }
    };
    let old = states.iter().take_while(|(after, _)| *after <= start.elapsed()).count();
    let mut states = states.into_iter().skip(old.saturating_sub(1)).peekable();
    loop {
        let next = states.peek().map(|(after, _)| start + *after);
        tokio::select! {
            () = async { sleep_until(next.expect("there is another state")).await }, if next.is_some() => {
                let (_, state) = states.next().expect("there is another state");
                log_state(&identity, &state);
                if session.send(state).await.is_err() {
                    break;
                }
            }
            message = session.receive() => match message {
                Some(message) => tracing::info!("{identity}: {message:?}"),
                None => break,
            }
        }
    }
    tracing::info!("{identity}: disconnected");
}

fn log_state(identity: &str, state: &DesiredState) {
    let schedule = state.instance.iter().flat_map(|instance| &instance.schedule);
    let times: Vec<u64> = schedule.map(|entry| entry.time).collect();
    tracing::info!("{identity}: sending revision {}, times of the schedule: {times:?}", state.revision);
}
