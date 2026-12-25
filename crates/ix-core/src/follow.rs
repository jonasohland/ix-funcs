//! A loop that runs for each grain of one input.

use std::{
    fmt,
    marker::PhantomData,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{
    Assets, Availability, Result, Tables, Tick, Validity,
    exchange::Object,
    gpu::Stream,
    input::VideoInput,
    mxl::Instance,
    output::VideoOutput,
    processor::{Info, Processor},
    running::{Event, Events},
    schedule::{Schedule, ScheduleLink},
    video::Frame,
    wait::{ThreadCounter, WaitFor},
};

/// A replaced flow does not change its old counter, so the loop checks it after this time.
const MAX_WAIT: Duration = Duration::from_millis(100);

const TIMING_COUNT: usize = 1024;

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

impl fmt::Display for Stats {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Self { grains, lost, overwritten, dropped, .. } = self;
        write!(f, "{grains} grains, {lost} lost, {overwritten} overwritten, {dropped} dropped")?;
        if let Some([processing, latency]) = self.timings() {
            write!(f, ", processing: median {:.0} us, max {:.0} us", processing.0, processing.1)?;
            write!(f, ", input commit to output commit: median {:.0} us, max {:.0} us", latency.0, latency.1)?;
        }
        Ok(())
    }
}

enum Progress {
    Wait(WaitFor),
    Stopped,
}

/// A loop without the types of its function.
pub(crate) trait Run<Params>: Send {
    /// Runs the loop on the calling thread until `stop` is set.
    fn run_until(&mut self, counter: &ThreadCounter, stop: &AtomicBool, events: &Events) -> Result<Stats>;
}

/// The tick whose work is not finished yet.
struct Current {
    index: u64,
    started: Instant,
    input_time: u64,
}

pub(crate) struct FollowLoop<Params, Prepare, Process, Values> {
    // Dropped first, because this waits for GPU work that uses the other members.
    stream: Option<Stream>,
    prepare: Prepare,
    process: Process,
    input: VideoInput,
    outputs: Vec<VideoOutput>,
    /// The memory of the outputs in the current tick.
    frames: Vec<Frame>,
    /// Is empty until the first tick.
    params: Option<Box<Object<Schedule<Params>>>>,
    schedule: Arc<ScheduleLink<Params>>,
    tables: Tables,
    assets: Assets,
    /// Is empty until the source has a grain.
    next: Option<u64>,
    current: Option<Current>,
    stats: Stats,
    mxl: Arc<Instance>,
    values: PhantomData<fn() -> Values>,
}

impl<Params, Prepare, Process, Values> FollowLoop<Params, Prepare, Process, Values>
where
    Params: Send,
    Prepare: FnMut(Tick, &Params, &Tables, &Assets) -> Values + Send,
    Process: Processor<Params, Values>,
{
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        stream: Option<Stream>,
        prepare: Prepare,
        process: Process,
        input: VideoInput,
        outputs: Vec<VideoOutput>,
        schedule: Arc<ScheduleLink<Params>>,
        tables: Tables,
        assets: Assets,
        mxl: Arc<Instance>,
    ) -> Self {
        let stats = Stats {
            processing: Vec::with_capacity(TIMING_COUNT),
            latency: Vec::with_capacity(TIMING_COUNT),
            ..Stats::default()
        };
        Self {
            stream,
            prepare,
            process,
            input,
            frames: Vec::with_capacity(outputs.len()),
            outputs,
            params: None,
            schedule,
            tables,
            assets,
            next: None,
            current: None,
            stats,
            mxl,
            values: PhantomData,
        }
    }

    /// Runs as far as possible without blocking.
    fn run(&mut self, stopping: bool, events: &Events) -> Result<Progress> {
        loop {
            if self.current.is_some() {
                if let Some(stream) = &mut self.stream
                    && !stream.finished()?
                {
                    return Ok(Progress::Wait(WaitFor::default()));
                }
                self.finish()?;
            }
            if stopping {
                return Ok(Progress::Stopped);
            }

            if self.input.update() {
                self.next = None;
                let flow_id = self.input.connection().map(|connection| connection.flow_id.clone());
                let input = self.input.name.clone();
                events(match flow_id {
                    Some(flow_id) => Event::Connected { input, flow_id },
                    None => Event::Disconnected { input },
                });
            }
            self.assets.update(|slot, version| events(Event::Asset { slot: slot.into(), version }));
            if !self.tables.ready() || !self.assets.ready() {
                return Ok(Progress::Wait(WaitFor::default()));
            }
            let Some(connection) = self.input.connection() else {
                return Ok(Progress::Wait(WaitFor::default()));
            };
            let source = &mut connection.source;
            let notification = source.notification();
            let index = match self.next {
                Some(index) => index,
                None => match source.newest()? {
                    // After the last grain of the output, if the flow already existed.
                    Some(newest) => {
                        let head = self.outputs.iter().filter_map(VideoOutput::head).max();
                        head.map_or(newest, |head| newest.max(head + 1))
                    }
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
                Availability::Closed => {
                    let flow_id = connection.flow_id.clone();
                    self.input.close();
                    self.next = None;
                    events(Event::Closed { input: self.input.name.clone(), flow_id });
                }
            }
        }
    }

    fn start(&mut self, index: u64) -> Result<()> {
        if self.outputs.iter().any(|output| output.head().is_some_and(|head| index <= head)) {
            self.next = Some(index + 1);
            self.stats.dropped += 1;
            return Ok(());
        }
        let source = &self.input.connection().expect("the input is connected").source;
        let (tick, input_time) = (source.tick(index), source.last_write_time()?);
        let started = Instant::now();
        let Some(input) = self.input.frame(index, self.stream.as_mut())? else {
            return self.lose(index);
        };
        self.next = Some(index + 1);
        self.frames.clear();
        for output in &mut self.outputs {
            self.frames.push(output.open(index)?);
        }

        self.schedule.progress.store(tick.time, Ordering::Relaxed);
        if let Some(new) = self.schedule.incoming.take()
            && let Some(old) = self.params.replace(new)
        {
            self.schedule.incoming.give_back(old);
        }
        let params = self.params.as_ref().expect("a loop starts with a schedule").at(tick.time);
        self.tables.update();
        let values = (self.prepare)(tick, params, &self.tables, &self.assets);
        self.process.process(Info {
            tick,
            params,
            values: &values,
            tables: &self.tables,
            assets: &self.assets,
            inputs: &[input],
            outputs: &self.frames,
            stream: self.stream.as_mut(),
        })?;
        for output in &mut self.outputs {
            output.download(self.stream.as_mut())?;
        }
        if let Some(stream) = &mut self.stream {
            stream.signal()?;
        }
        self.current = Some(Current { index, started, input_time });
        Ok(())
    }

    fn finish(&mut self) -> Result<()> {
        let Some(current) = self.current.take() else { return Ok(()) };
        let source = &mut self.input.connection().expect("the input is connected during a tick").source;
        let intact = source.check(current.index)? == Availability::Ready;
        for output in &mut self.outputs {
            output.commit(if intact { Validity::Valid } else { Validity::Invalid })?;
        }
        let processing = current.started.elapsed().as_secs_f32() * 1e6;
        let latency = self.mxl.time().saturating_sub(current.input_time) as f32 / 1e3;
        self.stats.add(processing, latency);
        self.stats.overwritten += u64::from(!intact);
        Ok(())
    }

    /// Writes invalid grains, so that readers of the outputs do not wait for them.
    fn lose(&mut self, index: u64) -> Result<()> {
        // MXL marks the grains that are skipped here as invalid when the next one is written.
        let source = &self.input.connection().expect("the input is connected").source;
        let newest = source.newest()?.unwrap_or(index);
        let oldest = (newest + 2).saturating_sub(source.grain_count() as u64);
        let last = index.max(oldest.saturating_sub(1));
        self.stats.lost += last - index + 1;
        self.next = Some(last + 1);
        self.outputs.iter_mut().try_for_each(|output| output.skip(last))
    }
}

impl<Params, Prepare, Process, Values> Run<Params> for FollowLoop<Params, Prepare, Process, Values>
where
    Params: Send,
    Prepare: FnMut(Tick, &Params, &Tables, &Assets) -> Values + Send,
    Process: Processor<Params, Values>,
{
    fn run_until(&mut self, counter: &ThreadCounter, stop: &AtomicBool, events: &Events) -> Result<Stats> {
        loop {
            // Read before the loop runs, so that no change is missed.
            let value = counter.load();
            match self.run(stop.load(Ordering::Relaxed), events)? {
                Progress::Wait(wait_for) => counter.wait(value, wait_for, MAX_WAIT)?,
                Progress::Stopped => return Ok(self.stats.clone()),
            }
        }
    }
}
