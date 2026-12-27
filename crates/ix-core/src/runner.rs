use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use crate::{
    Result,
    running::Events,
    stats::Stats,
    wait::{ThreadCounter, WaitFor},
};

/// A replaced flow does not change its old counter, so the loop checks it after this time.
const MAX_WAIT: Duration = Duration::from_millis(100);

pub(crate) enum Progress {
    Wait(WaitFor),
    /// A tick has started. A loop that is always behind never waits, so this lets it notice a stop.
    Continue,
    Stopped,
}

/// A loop without the types of its function.
pub(crate) trait Run<Params>: Send {
    /// Runs as far as possible without blocking.
    fn run(&mut self, stopping: bool, events: &Events) -> Result<Progress>;

    fn stats(&self) -> &Stats;
}

/// Runs the loop on the calling thread until `stop` is set.
pub(crate) fn run_until<Params>(
    runner: &mut dyn Run<Params>,
    counter: &ThreadCounter,
    stop: &AtomicBool,
    events: &Events,
) -> Result<Stats> {
    loop {
        // Read before the loop runs, so that no change is missed.
        let value = counter.load();
        match runner.run(stop.load(Ordering::Relaxed), events)? {
            Progress::Wait(wait_for) => counter.wait(value, wait_for, MAX_WAIT)?,
            Progress::Continue => {}
            Progress::Stopped => return Ok(runner.stats().clone()),
        }
    }
}
