//! The event loop of the process.

use std::time::Duration;

use ix_core::{Event, MediaFunction, mxl::Instance as Mxl};
use tokio::{sync::mpsc, task::JoinHandle, time::timeout};

use crate::{
    Error, Settings,
    control_plane::{ControlPlane, Transfer, endpoint, next_updates, transferred},
    manager::{AssetKey, Manager, Opened},
    task::{finished, interval, reached, unblock},
};

/// The number of assets that are loaded at the same time.
pub const MAX_TRANSFERS: usize = 4;
/// The shortest time between two reports of applied table updates.
const TABLE_STATUS_PERIOD: Duration = Duration::from_millis(100);
/// The time to finish the opening of a flow before the process ends.
const FLOW_JOB_TIMEOUT: Duration = Duration::from_secs(1);
/// The time between two attempts to release old copies of tables.
const COLLECT_PERIOD: Duration = Duration::from_secs(1);

/// Runs a media function until `stop` completes or a loop fails.
pub async fn serve<F: MediaFunction>(settings: Settings, stop: impl Future<Output = ()>) -> Result<(), Error> {
    let endpoint = endpoint(&settings.control_plane)?;
    let mxl = Mxl::open(&settings.domain)?;
    // Each event is the result of a call of the manager or of a closed flow, so the queue stays short.
    let (event_sender, mut events) = mpsc::unbounded_channel();
    let mut manager = Manager::<F>::new(mxl, settings.gpu, event_sender);
    let mut control_plane = ControlPlane::connect(endpoint, settings.identity, F::NAME, F::VERSION);
    // These timers continue during other events, so that frequent events do not delay them.
    let mut table_status = interval(TABLE_STATUS_PERIOD);
    let mut collect = interval(COLLECT_PERIOD);
    let mut flow_job: Option<JoinHandle<Option<Opened>>> = None;
    let mut transfers: Vec<(AssetKey, Transfer)> = Vec::with_capacity(MAX_TRANSFERS);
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
            Some(first) = control_plane.incoming.recv() => {
                let received = control_plane.receive(first);
                if received.is_new_connection {
                    manager.report_all();
                }
                if let Some(state) = received.state {
                    manager = blocking(manager, move |manager| manager.apply(state)).await;
                }
            }
            result = finished(flow_job.as_mut()) => {
                flow_job = None;
                if let Some(opened) = result {
                    manager.handle_opened(opened);
                }
            }
            () = reached(manager.next_flow_job_time()), if flow_job.is_none() => {
                let job = manager.next_flow_job();
                flow_job = Some(tokio::task::spawn_blocking(move || job.run()));
            }
            (key, result) = transferred(&mut transfers) => {
                manager = blocking(manager, move |manager| manager.handle_loaded(key, result)).await;
            }
            () = reached(manager.next_asset_time()), if transfers.len() < MAX_TRANSFERS => {
                if let Some((key, loader)) = manager.next_asset() {
                    let transfer = control_plane.fetch(key.asset.sha256, key.asset.size, loader);
                    transfers.push((key, transfer));
                }
            }
            _ = table_status.tick(), if manager.has_table_status() => manager.report_tables(),
            _ = collect.tick(), if manager.has_old_tables() => manager.collect_tables(),
            Some(updates) = next_updates(&mut control_plane.watch) => {
                manager =
                    blocking(manager, move |manager| updates.iter().for_each(|update| manager.update_tables(update)))
                        .await;
            }
        }
        control_plane.watch_tables(manager.table_user());
        for (key, transfer) in &mut transfers {
            if !manager.needs_asset(key) {
                transfer.cancel();
            }
        }
        control_plane.send(manager.take_messages());
    };
    if let Err(error) = &result {
        control_plane.report_failure(error.to_string(), manager.revision()).await;
    }
    drop(control_plane);
    blocking(manager, Manager::stop).await;
    // The process must not end while CUDA registers memory, but a flow must not stop it from ending.
    if flow_job.is_some() && timeout(FLOW_JOB_TIMEOUT, finished(flow_job.as_mut())).await.is_err() {
        tracing::warn!("the process ends while a flow is being opened");
    }
    result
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
