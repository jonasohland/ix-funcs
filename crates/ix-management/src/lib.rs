//! Connects a media function to the control plane and applies the desired state.

mod client;
mod instance;
mod settings;

use std::{process::ExitCode, time::Duration};

use ix_control::v1::{Failure, FunctionMessage, function_message::Message};
use ix_core::{Event, MediaFunction, mxl::Instance as Mxl};
use tokio::sync::mpsc;

use client::Incoming;
use instance::Manager;

pub use settings::Settings;

/// The time to send the last message before the process ends.
const LAST_MESSAGE_TIMEOUT: Duration = Duration::from_secs(1);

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
    let _logging = ix_logging::init();
    let result = Settings::from_env().and_then(|settings| {
        // One thread for the manager and one for DNS lookups, which can block for a long time. The
        // threads end when they are not used.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(2)
            .build()
            .map_err(Error::Runtime)?;
        let result = runtime.block_on(async {
            let stop = stop_signal().map_err(Error::Runtime)?;
            serve::<F>(settings, stop).await
        });
        // Does not wait for a DNS lookup. The manager has already stopped.
        runtime.shutdown_background();
        result
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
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

/// Runs a media function until `stop` completes or a loop fails.
pub async fn serve<F: MediaFunction>(settings: Settings, stop: impl Future<Output = ()>) -> Result<(), Error> {
    let endpoint = client::endpoint(&settings.control_plane)?;
    let mxl = Mxl::open(&settings.domain)?;
    let (event_sender, mut events) = mpsc::channel(64);
    let mut manager = Manager::<F>::new(mxl, settings.gpu, event_sender);
    let (incoming_sender, mut incoming) = mpsc::channel(16);
    let client = tokio::spawn(client::run(endpoint, settings, F::NAME, F::VERSION, incoming_sender));
    let mut outgoing = None;
    tokio::pin!(stop);

    let result = loop {
        tokio::select! {
            biased;
            () = &mut stop => break Ok(()),
            Some(event) = events.recv() => {
                if let Event::Failed { message } = event {
                    break Err(Error::Loop(message));
                }
                manager = blocking(manager, move |manager| manager.handle(event)).await;
            }
            Some(message) = incoming.recv() => {
                let mut state = None;
                let mut next = Some(message);
                while let Some(message) = next {
                    match message {
                        Incoming::Attached(sender) => {
                            outgoing = Some(sender);
                            manager.report_inputs();
                            // A state from the connection before this one is outdated.
                            state = None;
                        }
                        Incoming::State(new) => state = Some(new),
                        Incoming::Detached => outgoing = None,
                    }
                    next = incoming.try_recv().ok();
                }
                if let Some(state) = state {
                    manager = blocking(manager, move |manager| manager.apply(state)).await;
                }
            }
            () = tokio::time::sleep(instance::RETRY), if manager.is_opening() => {
                manager = blocking(manager, Manager::open_inputs).await;
            }
        }
        for message in manager.take_messages() {
            // Without a connection, messages are not needed. The next one starts with a new report.
            if let Some(sender) = &outgoing
                && let Err(mpsc::error::TrySendError::Full(_)) = sender.try_send(message)
            {
                tracing::warn!("a message to the control plane is lost, because the queue is full");
            }
        }
    };
    if let (Err(error), Some(sender)) = (&result, outgoing) {
        let failure =
            report_failure(Failure { error: error.to_string(), revision: manager.revision() }, sender, &mut incoming);
        if tokio::time::timeout(LAST_MESSAGE_TIMEOUT, failure).await.is_err() {
            tracing::warn!("the control plane has not ended the connection after the last message");
        }
    }
    client.abort();
    blocking(manager, Manager::stop).await;
    result
}

/// Returns when the control plane has ended the connection, because it has then read the message.
async fn report_failure(
    failure: Failure,
    sender: mpsc::Sender<FunctionMessage>,
    incoming: &mut mpsc::Receiver<Incoming>,
) {
    let message = FunctionMessage { message: Some(Message::Failure(failure)) };
    if sender.send(message).await.is_err() {
        return;
    }
    // This ends the stream to the control plane.
    drop(sender);
    while !matches!(incoming.recv().await, None | Some(Incoming::Detached)) {}
}

/// Opening flows and creating instances takes too long for the thread of the runtime.
async fn blocking<F: MediaFunction>(
    mut manager: Manager<F>,
    work: impl FnOnce(&mut Manager<F>) + Send + 'static,
) -> Manager<F> {
    let task = tokio::task::spawn_blocking(move || {
        work(&mut manager);
        manager
    });
    match task.await {
        Ok(manager) => manager,
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}
