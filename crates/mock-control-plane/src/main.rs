//! Sends one state to each function and writes the answers to the log.
//!
//!     mock-control-plane <address> <identity>=<state>...
//!
//! A state is JSON text, or `@` and the path of a file with it. SIGTERM ends the program.

use std::{collections::HashMap, error::Error, sync::Arc};

use ix_control::v1::DesiredState;
use mock_control_plane::{ControlPlane, Session, state_from_json};
use tokio::signal::unix::{SignalKind, signal};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let _logging = ix_logging::init();
    let mut arguments = std::env::args().skip(1);
    let address = arguments.next().ok_or("usage: mock-control-plane <address> <identity>=<state>...")?;
    let mut states = HashMap::new();
    for argument in arguments {
        let (identity, state) = argument.split_once('=').ok_or("an argument has no =")?;
        let json = match state.strip_prefix('@') {
            Some(path) => std::fs::read_to_string(path)?,
            None => state.into(),
        };
        let state = state_from_json(&json).map_err(|error| format!("the state of {identity}: {error}"))?;
        states.insert(identity.to_owned(), state);
    }
    let states = Arc::new(states);

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut control_plane = ControlPlane::start(address.parse()?).await?;
    tracing::info!("listening on {}", control_plane.address());
    loop {
        tokio::select! {
            _ = terminate.recv() => return Ok(()),
            _ = interrupt.recv() => return Ok(()),
            session = control_plane.accept() => {
                tokio::spawn(serve(session, states.clone()));
            }
        }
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
