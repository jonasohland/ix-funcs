//! Connects a media function to the control plane and applies the desired state.

mod client;
mod instance;
mod settings;

use std::{
    process::ExitCode,
    time::{Duration, Instant},
};

use ix_control::v1::{Failure, FetchRequest, FunctionMessage, TableUpdate, WatchRequest, function_message::Message};
use ix_core::{Event, MediaFunction, mxl::Instance as Mxl};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{Interval, MissedTickBehavior},
};

use client::{Incoming, Watch};
use instance::{AssetKey, Manager, Opened};

pub use settings::Settings;

/// The time to send the last message before the process ends.
const LAST_MESSAGE_TIMEOUT: Duration = Duration::from_secs(1);

/// The number of table updates that are applied before other events are handled.
const MAX_UPDATES: usize = 16;
/// The shortest time between two reports of applied table updates.
const TABLE_STATUS_PERIOD: Duration = Duration::from_millis(100);
/// The time to finish the opening of a flow before the process ends.
const FLOW_JOB_TIMEOUT: Duration = Duration::from_secs(1);
/// The time between two attempts to release old copies of tables.
const COLLECT_PERIOD: Duration = Duration::from_secs(1);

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
        // One thread for the manager, one for opening flows, one for loading assets, and two for DNS
        // lookups. All except the first can block for a long time. The threads end when they are not used.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(5)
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
    let identity = settings.identity.clone();
    let connection = tokio::spawn(client::run(endpoint.clone(), settings, F::NAME, F::VERSION, incoming_sender));
    let mut outgoing = None;
    let mut client = None;
    // The number of the instance, and its table updates.
    let mut watch: Option<(u64, Watch)> = None;
    // These timers continue during other events, so that frequent events do not delay them.
    let mut table_status = interval(TABLE_STATUS_PERIOD);
    let mut collect = interval(COLLECT_PERIOD);
    let mut flow_job: Option<JoinHandle<Option<Opened>>> = None;
    let mut asset_job = None;
    // The asset of the job. Dropping the sender cancels the transfer.
    let mut transfer: Option<(AssetKey, oneshot::Sender<()>)> = None;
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
                        Incoming::Attached(sender, new) => {
                            outgoing = Some(sender);
                            client = Some(new);
                            watch = None;
                            manager.report_all();
                            // A state from the connection before this one is outdated.
                            state = None;
                        }
                        Incoming::State(new) => state = Some(new),
                        Incoming::Detached => {
                            outgoing = None;
                            client = None;
                        }
                    }
                    next = incoming.try_recv().ok();
                }
                if let Some(state) = state {
                    manager = blocking(manager, move |manager| manager.apply(state)).await;
                }
            }
            result = finished(&mut flow_job) => {
                flow_job = None;
                if let Some(opened) = result {
                    manager.handle_opened(opened);
                }
            }
            () = reached(manager.next_job_time()), if flow_job.is_none() => {
                let job = manager.next_job();
                flow_job = Some(tokio::task::spawn_blocking(move || job.run()));
            }
            result = finished(&mut asset_job) => {
                asset_job = None;
                transfer = None;
                let (key, result) = result;
                if let Some(result) = result {
                    manager = blocking(manager, move |manager| manager.handle_asset(key, result)).await;
                }
            }
            () = reached(manager.next_asset_time()), if asset_job.is_none() => {
                if let Some((key, loader)) = manager.next_asset() {
                    let request = FetchRequest { identity: identity.clone(), sha256: key.asset.sha256.into() };
                    let (cancel, cancelled) = oneshot::channel();
                    let fetch = client::fetch(endpoint.clone(), request, loader, cancelled);
                    transfer = Some((key.clone(), cancel));
                    asset_job = Some(tokio::spawn(async move { (key, fetch.await) }));
                }
            }
            _ = table_status.tick(), if manager.has_table_status() => manager.report_tables(),
            _ = collect.tick(), if manager.has_old_tables() => manager.collect_tables(),
            Some(updates) = next_updates(&mut watch) => {
                manager =
                    blocking(manager, move |manager| updates.iter().for_each(|update| manager.update_tables(update)))
                        .await;
            }
        }
        // A new instance needs a new call, because it can have other tables.
        match (&client, manager.table_user()) {
            (Some(client), Some(user)) => {
                if let Some((_, watch)) = watch.as_ref().filter(|(number, _)| *number == user.number) {
                    watch.set_revision(user.revision);
                } else {
                    let request =
                        WatchRequest { identity: identity.clone(), instance: user.name, revision: user.revision };
                    watch = Some((user.number, Watch::start(client.clone(), request)));
                }
            }
            _ => watch = None,
        }
        if transfer.as_ref().is_some_and(|(key, _)| !manager.needs_asset(key)) {
            transfer = None;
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
    drop(watch);
    connection.abort();
    blocking(manager, Manager::stop).await;
    // The process must not end while CUDA registers memory, but a flow must not stop it from ending.
    if flow_job.is_some() && tokio::time::timeout(FLOW_JOB_TIMEOUT, finished(&mut flow_job)).await.is_err() {
        tracing::warn!("the process ends while a flow is being opened");
    }
    result
}

fn interval(period: Duration) -> Interval {
    let mut interval = tokio::time::interval(period);
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    interval
}

async fn finished<T>(job: &mut Option<JoinHandle<T>>) -> T {
    let Some(job) = job else { return std::future::pending().await };
    match job.await {
        Ok(result) => result,
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}

async fn reached(time: Option<Instant>) {
    match time {
        Some(time) => tokio::time::sleep_until(time.into()).await,
        None => std::future::pending().await,
    }
}

/// Waits for at least one update.
async fn next_updates(watch: &mut Option<(u64, Watch)>) -> Option<Vec<TableUpdate>> {
    let Some((_, watch)) = watch else { return std::future::pending().await };
    let mut updates = vec![watch.updates.recv().await?];
    updates.extend(std::iter::from_fn(|| watch.updates.try_recv().ok()).take(MAX_UPDATES - 1));
    Some(updates)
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

/// Creating instances takes too long for the thread of the runtime.
async fn blocking<F: MediaFunction>(
    mut manager: Manager<F>,
    work: impl FnOnce(&mut Manager<F>) + Send + 'static,
) -> Manager<F> {
    unblock(move || {
        work(&mut manager);
        manager
    })
    .await
}

/// Runs a function that blocks on another thread.
async fn unblock<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result,
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}
