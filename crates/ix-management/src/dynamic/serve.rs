use tokio::sync::mpsc;

use super::{DynamicFunction, manager::Manager};
use crate::{
    Error, Settings,
    control_plane::{ControlPlane, endpoint},
    task::{blocking, reached},
};

/// Runs a function with dynamic inputs and outputs until `stop` completes.
pub async fn serve_dynamic<F: DynamicFunction>(
    settings: Settings,
    stop: impl Future<Output = ()>,
) -> Result<(), Error> {
    let endpoint = endpoint(&settings.control_plane)?;
    let (failure_sender, mut failures) = mpsc::unbounded_channel();
    let mut manager = Manager::<F>::new(settings.domain, failure_sender);
    let mut control_plane = ControlPlane::connect(endpoint, settings.identity, F::NAME, F::VERSION);
    tokio::pin!(stop);
    loop {
        tokio::select! {
            biased;
            () = &mut stop => break,
            Some(failure) = failures.recv() => {
                manager = blocking(manager, move |manager| manager.handle_failure(failure)).await;
            }
            Some(received) = control_plane.receive() => {
                if received.is_new_connection {
                    manager.report_all();
                }
                if let Some(state) = received.state {
                    manager = blocking(manager, move |manager| manager.apply(state)).await;
                }
            }
            () = reached(manager.next_attempt()) => manager = blocking(manager, Manager::open_next).await,
        }
        control_plane.send(manager.take_messages());
    }
    drop(control_plane);
    blocking(manager, Manager::stop).await;
    Ok(())
}
