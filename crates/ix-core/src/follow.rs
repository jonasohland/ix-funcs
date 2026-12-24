//! A loop that runs for each grain of one input.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use crate::{
    Availability, Error, Grain, Result, Tick, Validity,
    sink::FlowSink,
    source::FlowSource,
    wait::{ThreadCounter, WaitFor},
};

/// A replaced flow does not change its old counter, so the loop checks it after this time.
const MAX_WAIT: Duration = Duration::from_millis(100);

const TIMING_COUNT: usize = 1024;

/// The processing of one tick. Neither function blocks.
pub trait Process: Send {
    /// Starts the work. The grains stay valid until `finished` has returned true.
    fn start(&mut self, tick: Tick, input: &Grain, output: &Grain) -> Result<()>;

    fn finished(&mut self) -> Result<bool>;
}

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub grains: u64,
    /// Input grains that were marked as invalid or were overwritten before the loop read them.
    pub lost: u64,
    /// Input grains that were overwritten during the processing.
    pub overwritten: u64,
    /// Grains for which the output was already ahead.
    pub dropped: u64,
    /// Microseconds from the start of the processing to the commit, for the last grains.
    processing: Vec<f32>,
    /// Microseconds from the commit of the input to the commit of the output.
    latency: Vec<f32>,
}

impl Stats {
    fn add(&mut self, processing: f32, latency: f32) {
        let position = self.grains as usize % TIMING_COUNT;
        if self.processing.len() < TIMING_COUNT {
            self.processing.push(processing);
            self.latency.push(latency);
        } else {
            self.processing[position] = processing;
            self.latency[position] = latency;
        }
        self.grains += 1;
    }

    /// Median and maximum of the processing time and the latency, in microseconds.
    pub fn timings(&self) -> Option<[(f32, f32); 2]> {
        let summary = |values: &[f32]| {
            let mut sorted = values.to_vec();
            sorted.sort_by(f32::total_cmp);
            Some((*sorted.get(sorted.len() / 2)?, *sorted.last()?))
        };
        Some([summary(&self.processing)?, summary(&self.latency)?])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Stopped,
    /// The input flow has been removed or replaced. The loop can continue after `reconnect`.
    InputClosed,
}

enum Progress {
    Wait(WaitFor),
    End(End),
}

struct Running {
    started: Instant,
    input_time: u64,
}

pub struct FollowLoop<P> {
    // Dropped first, because this waits for GPU work that uses the grains.
    process: P,
    /// Is empty after `End::InputClosed`. MXL returns the old reader for a flow as long as it is open.
    source: Option<FlowSource>,
    sink: FlowSink,
    /// Is empty until the source has a grain.
    next: Option<u64>,
    running: Option<(u64, Running)>,
    stats: Stats,
    now: Box<dyn Fn() -> u64 + Send>,
}

impl<P: Process> FollowLoop<P> {
    /// Starts with the newest grain of the source. `now` returns the TAI time in nanoseconds.
    pub fn new(source: FlowSource, sink: FlowSink, process: P, now: impl Fn() -> u64 + Send + 'static) -> Self {
        let stats = Stats {
            processing: Vec::with_capacity(TIMING_COUNT),
            latency: Vec::with_capacity(TIMING_COUNT),
            ..Stats::default()
        };
        Self { next: None, process, source: Some(source), sink, running: None, stats, now: Box::new(now) }
    }

    /// Replaces the input after `End::InputClosed`. `connect` prepares the processing for it.
    pub fn reconnect(
        &mut self,
        source: FlowSource,
        connect: impl FnOnce(&mut P, &FlowSource) -> Result<()>,
    ) -> Result<()> {
        connect(&mut self.process, &source)?;
        self.source = Some(source);
        self.next = None;
        Ok(())
    }

    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    /// Runs as far as possible without blocking.
    fn run(&mut self, stopping: bool) -> Result<Progress> {
        loop {
            let Some(source) = &mut self.source else {
                return Ok(Progress::End(if stopping { End::Stopped } else { End::InputClosed }));
            };
            if let Some((index, running)) = &self.running {
                let index = *index;
                if !self.process.finished()? {
                    return Ok(Progress::Wait(WaitFor::default()));
                }
                let intact = source.check(index)? == Availability::Ready;
                self.sink.commit(if intact { Validity::Valid } else { Validity::Invalid })?;
                let processing = running.started.elapsed().as_secs_f32() * 1e6;
                let latency = (self.now)().saturating_sub(running.input_time) as f32 / 1e3;
                self.stats.add(processing, latency);
                self.stats.overwritten += u64::from(!intact);
                self.running = None;
            }
            if stopping {
                return Ok(Progress::End(End::Stopped));
            }

            let notification = source.notification();
            let index = match self.next {
                Some(index) => index,
                None => match source.newest()? {
                    Some(newest) => self.sink.head().map_or(newest, |head| newest.max(head + 1)),
                    // The flow is empty. This index is never reached, but the check finds a closed flow.
                    None => u64::MAX,
                },
            };
            match source.check(index)? {
                Availability::Ready => self.start(index)?,
                Availability::Pending => {
                    if index != u64::MAX {
                        self.next = Some(index);
                    }
                    return Ok(Progress::Wait(WaitFor { flow: Some(notification) }));
                }
                Availability::Lost => self.lose(index)?,
                Availability::Closed => self.source = None,
            }
        }
    }

    fn start(&mut self, index: u64) -> Result<()> {
        let source = self.source.as_mut().expect("the input is open");
        let Some(input) = source.grain(index)? else {
            return self.lose(index);
        };
        self.next = Some(index + 1);
        let Some(output) = self.sink.open(index)? else {
            self.stats.dropped += 1;
            return Ok(());
        };
        if input.size != output.size {
            return Err(Error::Unsupported("the input and output grains have different sizes".into()));
        }
        let running = Running { started: Instant::now(), input_time: source.last_write_time()? };
        self.process.start(source.tick(index), &input, &output)?;
        self.running = Some((index, running));
        Ok(())
    }

    /// Writes an invalid grain, so that readers of the output do not wait for it.
    fn lose(&mut self, index: u64) -> Result<()> {
        // MXL marks the grains that are skipped here as invalid when the next one is written.
        let source = self.source.as_ref().expect("the input is open");
        let newest = source.newest()?.unwrap_or(index);
        let oldest = (newest + 2).saturating_sub(source.grain_count() as u64);
        let last = index.max(oldest.saturating_sub(1));
        self.stats.lost += last - index + 1;
        if self.sink.open(last)?.is_some() {
            self.sink.commit(Validity::Invalid)?;
        }
        self.next = Some(last + 1);
        Ok(())
    }

    /// Runs the loop on the calling thread until `stop` is set or the input is closed.
    pub fn run_until(&mut self, counter: &ThreadCounter, stop: &AtomicBool) -> Result<End> {
        loop {
            // Read before the loop runs, so that no change is missed.
            let value = counter.load();
            match self.run(stop.load(Ordering::Relaxed))? {
                Progress::Wait(wait_for) => counter.wait(value, wait_for, MAX_WAIT)?,
                Progress::End(end) => return Ok(end),
            }
        }
    }
}
