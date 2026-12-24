//! The log output of a media function.

use std::io::IsTerminal;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;

/// Writes `tracing` events to stderr. `RUST_LOG` sets the filter, and the default is `info`.
///
/// A thread writes the output, so that a loop never waits for it. If its queue is full, events
/// are lost. Dropping the guard writes the remaining events.
pub fn init() -> WorkerGuard {
    let (writer, guard) = tracing_appender::non_blocking(std::io::stderr());
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(writer)
        .init();
    guard
}
