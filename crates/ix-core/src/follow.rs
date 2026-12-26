//! A loop that runs for each grain or audio block of one input.

use std::{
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
    input::Input,
    mxl::Instance,
    output::Output,
    processor::{Info, Media, Processor},
    running::{Event, Events},
    schedule::{Schedule, ScheduleLink},
    source::Source,
    stats::Stats,
    wait::{ThreadCounter, WaitFor},
};

/// A replaced flow does not change its old counter, so the loop checks it after this time.
const MAX_WAIT: Duration = Duration::from_millis(100);

const NEVER: u64 = u64::MAX;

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
    input_time: Option<u64>,
}

pub(crate) struct Resources<Params> {
    pub stream: Option<Stream>,
    pub input: Input,
    pub input_media: Media,
    pub outputs: Vec<Output>,
    /// One for each output.
    pub output_media: Vec<Media>,
    pub schedule: Arc<ScheduleLink<Params>>,
    pub tables: Tables,
    pub assets: Assets,
    pub mxl: Arc<Instance>,
}

pub(crate) struct FollowLoop<Params, Prepare, Process, Values> {
    // Dropped first, because this waits for GPU work that uses the other members.
    stream: Option<Stream>,
    prepare: Prepare,
    process: Process,
    input: Input,
    /// The memory of the input in the current tick.
    input_media: Media,
    outputs: Vec<Output>,
    /// The memory of the outputs in the current tick.
    output_media: Vec<Media>,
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
    pub fn new(prepare: Prepare, process: Process, resources: Resources<Params>) -> Self {
        let Resources { stream, input, input_media, outputs, output_media, schedule, tables, assets, mxl } = resources;
        Self {
            stream,
            prepare,
            process,
            input,
            input_media,
            outputs,
            output_media,
            params: None,
            schedule,
            tables,
            assets,
            next: None,
            current: None,
            stats: Stats::new(),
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

            self.update_connection(events);
            self.assets.update(|slot, version| events(Event::Asset { slot: slot.into(), version }));
            if !self.tables.ready() || !self.assets.ready() {
                return Ok(Progress::Wait(WaitFor::default()));
            }
            let Some(connection) = self.input.connection() else {
                return Ok(Progress::Wait(WaitFor::default()));
            };
            let source = connection.source();
            let notification = source.notification();
            let index = match self.next {
                Some(index) => index,
                None => first_index(source, &self.outputs)?,
            };
            match source.check(index)? {
                Availability::Ready => self.start(index)?,
                Availability::Pending => {
                    if index != NEVER {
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

    fn update_connection(&mut self, events: &Events) {
        if !self.input.update() {
            return;
        }
        self.next = None;
        let flow_id = self.input.connection().map(|connection| connection.flow_id.clone());
        let input = self.input.name.clone();
        events(match flow_id {
            Some(flow_id) => Event::Connected { input, flow_id },
            None => Event::Disconnected { input },
        });
    }

    fn start(&mut self, index: u64) -> Result<()> {
        if self.outputs.iter().any(|output| output.head().is_some_and(|head| index <= head)) {
            self.next = Some(index + 1);
            self.stats.dropped += 1;
            return Ok(());
        }
        let source = self.input.connection().expect("the input is connected").source();
        let (tick, input_time) = (source.tick(index), source.last_write_time()?);
        let started = Instant::now();
        if !self.input.read(index, self.stream.as_mut(), &mut self.input_media)? {
            return self.lose(index);
        }
        self.next = Some(index + 1);
        for (output, media) in self.outputs.iter_mut().zip(&mut self.output_media) {
            output.open(index, media)?;
        }

        self.update_schedule(tick);
        let params = self.params.as_ref().expect("a loop starts with a schedule").at(tick.time);
        self.tables.update();
        let values = (self.prepare)(tick, params, &self.tables, &self.assets);
        self.process.process(Info {
            tick,
            params,
            values: &values,
            tables: &self.tables,
            assets: &self.assets,
            inputs: std::slice::from_ref(&self.input_media),
            outputs: &mut self.output_media,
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

    fn update_schedule(&mut self, tick: Tick) {
        self.schedule.progress.store(tick.time, Ordering::Relaxed);
        if let Some(new) = self.schedule.incoming.take()
            && let Some(old) = self.params.replace(new)
        {
            self.schedule.incoming.give_back(old);
        }
    }

    fn finish(&mut self) -> Result<()> {
        let Some(current) = self.current.take() else { return Ok(()) };
        let intact = self.input.is_intact(current.index)?;
        let validity = if intact { Validity::Valid } else { Validity::Invalid };
        for (output, media) in self.outputs.iter_mut().zip(&self.output_media) {
            output.commit(current.index, media, validity)?;
        }
        let processing = current.started.elapsed().as_secs_f32() * 1e6;
        let latency = current.input_time.map(|time| self.mxl.time().saturating_sub(time) as f32 / 1e3);
        self.stats.add(processing, latency);
        self.stats.overwritten += u64::from(!intact);
        Ok(())
    }

    /// Writes invalid grains or silence, so that readers of the outputs do not wait for them.
    fn lose(&mut self, index: u64) -> Result<()> {
        // MXL marks the grains that are skipped here as invalid when the next one is written, and replaces
        // samples with silence.
        let source = self.input.connection().expect("the input is connected").source();
        let newest = source.newest()?.unwrap_or(index);
        let oldest = (newest + 2).saturating_sub(source.capacity());
        let last = index.max(oldest.saturating_sub(1));
        self.stats.lost += last - index + 1;
        self.next = Some(last + 1);
        self.outputs.iter_mut().try_for_each(|output| output.skip(last))
    }
}

fn first_index(source: &dyn Source, outputs: &[Output]) -> Result<u64> {
    // The flow is empty. This index is never reached, but the check finds a closed flow.
    let Some(newest) = source.newest()? else { return Ok(NEVER) };
    // After the last grain of the output, if the flow already existed.
    let head = outputs.iter().filter_map(Output::head).max();
    Ok(head.map_or(newest, |head| newest.max(head + 1)))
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
