//! Connects a media function to the control plane and applies the desired state.

mod backoff;
mod control_plane;
mod desired_state;
mod dynamic;
mod manager;
mod serve;
mod settings;
mod status;
mod task;

use std::{pin::Pin, process::ExitCode};

use ix_core::MediaFunction;

pub use dynamic::{Context, DynamicFunction, Monitor, Names, Port, PortError, Update, serve_dynamic};
pub use serve::serve;
pub use settings::Settings;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Settings(String),
    #[error(transparent)]
    Core(#[from] ix_core::Error),
    /// An instance cannot continue after this.
    #[error("a loop has failed: {0}")]
    Loop(String),
    #[error("cannot start the runtime: {0}")]
    Runtime(std::io::Error),
}

/// The `main` function of a media function. Returns after SIGTERM or SIGINT, or if a loop fails.
pub fn run<F: MediaFunction>() -> ExitCode {
    run_until_signal(async |settings, stop| serve::<F>(settings, stop).await)
}

/// The same as `run`, for a function with dynamic inputs and outputs.
pub fn run_dynamic<F: DynamicFunction>() -> ExitCode {
    run_until_signal(async |settings, stop| serve_dynamic::<F>(settings, stop).await)
}

fn run_until_signal(serve: impl AsyncFnOnce(Settings, Signal) -> Result<(), Error>) -> ExitCode {
    let _logging = ix_logging::init();
    match Settings::from_env().and_then(|settings| run_with(settings, serve)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

type Signal = Pin<Box<dyn Future<Output = ()>>>;

fn run_with(settings: Settings, serve: impl AsyncFnOnce(Settings, Signal) -> Result<(), Error>) -> Result<(), Error> {
    // One thread for the manager, one for opening flows, one for each transfer of an asset, and two
    // for DNS lookups. All except the first can block for a long time. The threads end when they are not used.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(4 + control_plane::MAX_TRANSFERS)
        .build()
        .map_err(Error::Runtime)?;
    let result = runtime.block_on(async {
        let stop = stop_signal().map_err(Error::Runtime)?;
        serve(settings, Box::pin(stop)).await
    });
    // Does not wait for a DNS lookup. The manager has already stopped.
    runtime.shutdown_background();
    result
}

fn stop_signal() -> std::io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    })
}
