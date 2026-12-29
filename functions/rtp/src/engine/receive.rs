use std::time::Instant;

use ix_packet_flow::Writer;
use ix_rtp::{MAX_PATHS, Now, Receiver, ReceiverStats};

use crate::{io::Buffer, settings::ReceiverSettings};

/// Writes the packets of one stream to a flow.
pub struct ReceiveStream {
    name: String,
    receiver: Receiver<Buffer>,
    writer: Writer,
    path_count: usize,
    /// The values of the last report.
    reported: ReceiverStats,
    is_receiving: bool,
}

impl ReceiveStream {
    pub fn new(name: &str, receiver: Receiver<Buffer>, writer: Writer, settings: &ReceiverSettings) -> Self {
        let path_count = settings.paths.len();
        let reported = ReceiverStats::default();
        Self { name: name.into(), receiver, writer, path_count, reported, is_receiving: false }
    }

    pub fn configure(&mut self, settings: &ReceiverSettings) {
        self.receiver.configure(settings.config);
        self.path_count = settings.paths.len();
    }

    pub fn receive(&mut self, path: usize, buffer: Buffer, now: Now, free: &mut Vec<Buffer>) {
        self.receiver.receive(path, buffer, now, &mut self.writer, free);
    }

    /// Returns when it must be called again.
    pub fn poll(&mut self, now: Instant, free: &mut Vec<Buffer>) -> Option<Instant> {
        self.receiver.deadline()?;
        self.receiver.poll(now, &mut self.writer, free);
        self.receiver.deadline()
    }

    /// Writes the problems since the last report to the log.
    pub fn report(&mut self) {
        let stats = self.receiver.stats().clone();
        let old = std::mem::replace(&mut self.reported, stats.clone());
        let received = |path: usize| stats.paths[path].received - old.paths[path].received;
        let is_receiving = received(0) + received(1) > 0;
        if is_receiving != std::mem::replace(&mut self.is_receiving, is_receiving) {
            tracing::info!("{}: {}", self.name, if is_receiving { "receives packets" } else { "receives no packets" });
        }
        let mut problems = Vec::new();
        let mut add = |count: u64, text: &str| {
            if count > 0 {
                problems.push(format!("{count} {text}"));
            }
        };
        add(stats.lost - old.lost, "lost packets");
        add(stats.damaged - old.damaged, "damaged packets");
        add(stats.ignored - old.ignored, "ignored packets");
        if self.path_count == MAX_PATHS && is_receiving {
            for path in 0..MAX_PATHS {
                if received(path) == 0 {
                    problems.push(format!("no packets on path {}", path + 1));
                }
                // The number can also decrease, when a packet was only late.
                let missing = stats.paths[path].missing.saturating_sub(old.paths[path].missing);
                if missing > 0 {
                    problems.push(format!("{missing} packets missing on path {}", path + 1));
                }
            }
        }
        if let Some(error) = self.receiver.take_error() {
            problems.push(format!("last error: {error}"));
        }
        if !problems.is_empty() {
            tracing::warn!("{}: {}", self.name, problems.join(", "));
        }
    }
}
