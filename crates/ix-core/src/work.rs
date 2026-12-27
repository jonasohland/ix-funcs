//! The part of a tick that is the same for all kinds of loops.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{
    Assets, Result, Tables, Tick, Validity,
    exchange::Object,
    gpu::{Stream, Uploads},
    mxl::Instance,
    output::Output,
    processor::{Info, InputStatus, Media, Processor},
    running::{Event, Events},
    schedule::{Schedule, ScheduleLink},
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

/// The tick whose work is not finished yet.
struct Current {
    index: u64,
    started: Instant,
    input_time: Option<u64>,
}

/// The inputs of one tick.
pub(crate) struct Read<'a> {
    pub media: &'a [Media],
    /// One for each input.
    pub statuses: &'a [InputStatus],
    /// The time at which the tick started to read its inputs.
    pub started: Instant,
    /// TAI time of the last commit in the inputs.
    pub input_time: Option<u64>,
}

/// The processor with its outputs and data.
pub(crate) struct Work<Params, Process> {
    // Dropped first, because this waits for GPU work that uses the other members.
    pub stream: Option<Stream>,
    pub uploads: Option<Uploads>,
    pub process: Process,
    pub outputs: Vec<Output>,
    /// The memory of the outputs in the current tick.
    pub output_media: Vec<Media>,
    /// Is empty until the first tick.
    pub params: Option<Box<Object<Schedule<Params>>>>,
    pub schedule: Arc<ScheduleLink<Params>>,
    pub tables: Tables,
    pub assets: Assets,
    pub stats: Stats,
    pub mxl: Arc<Instance>,
    current: Option<Current>,
}

impl<Params, Process> Work<Params, Process> {
    pub fn new(
        (stream, uploads): (Option<Stream>, Option<Uploads>),
        process: Process,
        (outputs, output_media): (Vec<Output>, Vec<Media>),
        schedule: Arc<ScheduleLink<Params>>,
        (tables, assets): (Tables, Assets),
        mxl: Arc<Instance>,
    ) -> Self {
        Self {
            stream,
            uploads,
            process,
            outputs,
            output_media,
            params: None,
            schedule,
            tables,
            assets,
            stats: Stats::new(),
            mxl,
            current: None,
        }
    }

    /// The index of the tick that `commit` must be called for.
    pub fn current(&self) -> Option<u64> {
        self.current.as_ref().map(|current| current.index)
    }

    pub fn is_finished(&mut self) -> Result<bool> {
        self.stream.as_mut().map_or(Ok(true), |stream| Ok(stream.finished()?))
    }

    /// Takes new assets. Returns whether the loop has the data that it needs for a tick.
    pub fn update_assets(&mut self, events: &Events) -> bool {
        self.assets.update(|slot, version| events(Event::Asset { slot: slot.into(), version }));
        self.tables.ready() && self.assets.ready()
    }

    /// The highest index of the last grains or blocks of the outputs.
    pub fn head(&self) -> Option<u64> {
        self.outputs.iter().filter_map(Output::head).max()
    }

    /// Takes the newest schedule and table rows.
    pub fn update_data(&mut self, tick: Tick) {
        self.schedule.progress.store(tick.time, Ordering::Relaxed);
        if let Some(new) = self.schedule.incoming.take()
            && let Some(old) = self.params.replace(new)
        {
            self.schedule.incoming.give_back(old);
        }
        self.tables.update();
    }

    /// Must be called after `update_data`.
    pub fn params(&self, tick: Tick) -> &Params {
        self.params.as_ref().expect("a loop starts with a schedule").at(tick.time)
    }

    /// Calls the processor and adds the copies of the outputs to the stream. The index must be after the
    /// head of each output.
    pub fn start<Values>(&mut self, tick: Tick, values: &Values, read: Read) -> Result<()>
    where
        Process: Processor<Params, Values>,
    {
        for (output, media) in self.outputs.iter_mut().zip(&mut self.output_media) {
            output.open(tick.index, media)?;
        }
        self.process.process(Info {
            tick,
            params: self.params.as_ref().expect("a loop starts with a schedule").at(tick.time),
            values,
            tables: &self.tables,
            assets: &self.assets,
            inputs: read.media,
            input_statuses: read.statuses,
            outputs: &mut self.output_media,
            stream: self.stream.as_mut(),
        })?;
        for output in &mut self.outputs {
            output.download(self.stream.as_mut())?;
        }
        if let Some(stream) = &mut self.stream {
            // The processor does not have to use all inputs.
            if let Some(uploads) = &mut self.uploads {
                uploads.finish_before(stream)?;
            }
            stream.signal()?;
        }
        self.current = Some(Current { index: tick.index, started: read.started, input_time: read.input_time });
        Ok(())
    }

    /// Commits the outputs. They are invalid if an input was overwritten during the tick. Returns the time since
    /// the start of the tick.
    pub fn commit(&mut self, intact: bool) -> Result<Duration> {
        let current = self.current.take().expect("a tick has started");
        let validity = if intact { Validity::Valid } else { Validity::Invalid };
        for (output, media) in self.outputs.iter_mut().zip(&self.output_media) {
            output.commit(current.index, media, validity)?;
        }
        let processing = current.started.elapsed();
        let latency = current.input_time.map(|time| self.mxl.time().saturating_sub(time) as f32 / 1e3);
        self.stats.add(processing.as_secs_f32() * 1e6, latency);
        self.stats.overwritten += u64::from(!intact);
        Ok(processing)
    }
}
