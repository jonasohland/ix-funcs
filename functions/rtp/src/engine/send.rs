use std::{
    io,
    time::{Duration, Instant},
};

use ix_management::Monitor;
use ix_packet_flow::{Entry, Read, Reader};
use ix_rtp::{FrameRate, Head, MAX_PATHS, Now, Sender};

use super::pacing::{Deviation, Pacing, Schedule};
use crate::{
    io::{BATCH_SIZE, Packet},
    settings::SenderSettings,
};

/// The stream is closed and opened again if no path has worked for this time.
const MAX_ERROR_TIME: Duration = Duration::from_secs(1);
/// The time between two checks whether the flow was removed.
const CLOSED_INTERVAL: Duration = Duration::from_secs(1);

/// Sends the entries of a flow. Each entry is a frame.
pub struct SendStream {
    name: String,
    reader: Reader,
    sender: Sender,
    pacing: Pacing,
    path_count: usize,
    /// The frame that is sent at the moment.
    data: Vec<u8>,
    transmission: Option<Transmission>,
    monitor: Monitor,
    has_failed: bool,
    /// The start of the time in which all paths have only had errors.
    error_start: Option<Instant>,
    next_closed_check: Instant,
    stats: Stats,
}

struct Transmission {
    count: usize,
    schedule: Schedule,
    /// The number of packets that were sent on each path.
    sent: [usize; MAX_PATHS],
}

/// The problems since the last report.
#[derive(Default)]
struct Stats {
    frames: u64,
    late: u64,
    max_delay: Duration,
    skipped: u64,
    unsent: u64,
    last_error: Option<String>,
}

impl Stats {
    fn add_deviation(&mut self, deviation: Option<Deviation>) {
        match deviation {
            None => {}
            Some(Deviation::Late(delay)) => {
                self.late += 1;
                self.max_delay = self.max_delay.max(delay);
            }
            Some(Deviation::TooEarly(time)) => {
                self.last_error = Some(format!("a frame has a time that is {time:?} in the future"));
            }
        }
    }
}

impl SendStream {
    pub fn new(
        name: &str,
        reader: Reader,
        sender: Sender,
        settings: &SenderSettings,
        frame_rate: FrameRate,
        monitor: Monitor,
    ) -> Self {
        Self {
            name: name.into(),
            reader,
            sender,
            pacing: Pacing::new(settings.offset, frame_rate),
            path_count: settings.paths.len(),
            data: Vec::new(),
            transmission: None,
            monitor,
            has_failed: false,
            error_start: None,
            next_closed_check: Instant::now(),
            stats: Stats::default(),
        }
    }

    pub fn configure(&mut self, settings: &SenderSettings) {
        self.sender.payload_type = settings.payload_type;
        self.pacing.offset = settings.offset;
        self.path_count = settings.paths.len();
    }

    /// Sends all packets that are due. `send` returns the number of packets that were sent on a path.
    pub fn send(&mut self, now: Now, mut send: impl FnMut(usize, &[Packet]) -> io::Result<usize>) {
        while !self.has_failed {
            if self.transmission.is_none() {
                self.transmission = self.next_transmission(now);
            }
            let Some(mut transmission) = self.transmission.take() else { return };
            let is_complete = self.send_due(&mut transmission, now.monotonic, &mut send);
            if !is_complete {
                self.transmission = Some(transmission);
                return;
            }
        }
    }

    fn fail(&mut self, error: impl Into<String>) {
        self.has_failed = true;
        self.monitor.fail(error);
    }

    fn next_transmission(&mut self, now: Now) -> Option<Transmission> {
        loop {
            let entry = self.read(now.monotonic)?;
            self.stats.frames += 1;
            match self.sender.start(&self.data, &entry.info) {
                Ok(count) => {
                    let (schedule, deviation) = self.pacing.schedule(entry.info.presentation_time, now);
                    self.stats.add_deviation(deviation);
                    return Some(Transmission { count, schedule, sent: [0; _] });
                }
                Err(error) => {
                    self.stats.skipped += 1;
                    self.stats.last_error = Some(error.to_string());
                }
            }
        }
    }

    fn read(&mut self, now: Instant) -> Option<Entry> {
        loop {
            match self.reader.read(&mut self.data) {
                Ok(Read::Entry(entry)) => return Some(entry),
                Ok(Read::Lost) => self.stats.skipped += 1,
                Ok(Read::Closed) => self.fail("the flow is closed"),
                Ok(Read::Pending) => {
                    if now >= self.next_closed_check {
                        self.next_closed_check = now + CLOSED_INTERVAL;
                        if self.reader.is_closed() {
                            self.fail("the flow is closed");
                        }
                    }
                    return None;
                }
                Err(error) => self.fail(error.to_string()),
            }
            if self.has_failed {
                return None;
            }
        }
    }

    /// Returns true if nothing more has to be sent for this frame.
    fn send_due(
        &mut self,
        transmission: &mut Transmission,
        now: Instant,
        send: &mut impl FnMut(usize, &[Packet]) -> io::Result<usize>,
    ) -> bool {
        let count = transmission.count;
        let Some(due) = transmission.schedule.due(count, now) else { return false };
        let (mut has_sent, mut error) = (false, None);
        for (path, sent) in transmission.sent[..self.path_count].iter_mut().enumerate() {
            while *sent < due {
                let batch = *sent..due.min(*sent + BATCH_SIZE);
                match self.send_batch(batch, |packets| send(path, packets)) {
                    Ok(0) => break,
                    Ok(count) => {
                        has_sent = true;
                        *sent += count;
                    }
                    Err(new) => {
                        self.stats.unsent += (due - *sent) as u64;
                        *sent = due;
                        error = Some(format!("path {}: {new}", path + 1));
                    }
                }
            }
        }
        if let Some(error) = error {
            self.stats.last_error = Some(error.clone());
            if !has_sent && now.duration_since(*self.error_start.get_or_insert(now)) >= MAX_ERROR_TIME {
                self.fail(error);
            }
        }
        if has_sent {
            self.error_start = None;
        }
        let sent = &transmission.sent[..self.path_count];
        if sent.iter().all(|sent| *sent == count) {
            return true;
        }
        if !transmission.schedule.has_expired(now) {
            return false;
        }
        self.stats.unsent += sent.iter().map(|sent| (count - sent) as u64).sum::<u64>();
        true
    }

    fn send_batch(
        &self,
        indexes: std::ops::Range<usize>,
        send: impl FnOnce(&[Packet]) -> io::Result<usize>,
    ) -> io::Result<usize> {
        let count = indexes.len();
        let mut heads = [Head::EMPTY; BATCH_SIZE];
        let mut parts = [const { 0..0 }; BATCH_SIZE];
        for ((index, head), part) in indexes.zip(&mut heads).zip(&mut parts) {
            *part = self.sender.packet(index, head);
        }
        let mut packets = [Packet { head: &[], data: &[] }; BATCH_SIZE];
        for ((packet, head), part) in packets.iter_mut().zip(&heads).zip(parts).take(count) {
            *packet = Packet { head: head.bytes(), data: &self.data[part] };
        }
        send(&packets[..count])
    }

    /// Writes the problems since the last report to the log.
    pub fn report(&mut self) {
        let Stats { frames, late, max_delay, skipped, unsent, last_error } = std::mem::take(&mut self.stats);
        let mut problems = Vec::new();
        if late > 0 {
            problems.push(format!("{late} of {frames} frames late by up to {:.1} ms", max_delay.as_secs_f64() * 1e3));
        }
        if skipped > 0 {
            problems.push(format!("frames skipped {skipped} times"));
        }
        if unsent > 0 {
            problems.push(format!("{unsent} packets not sent"));
        }
        if let Some(error) = last_error {
            problems.push(format!("last error: {error}"));
        }
        if !problems.is_empty() {
            tracing::warn!("{}: {}", self.name, problems.join(", "));
        }
    }
}
