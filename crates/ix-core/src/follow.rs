//! A loop that runs for each grain or audio block of one input.

use std::{marker::PhantomData, time::Instant};

use crate::{
    Assets, Availability, Result, Tables, Tick,
    input::Input,
    output::Output,
    processor::{InputStatus, Media, Processor},
    runner::{Progress, Run},
    running::{Event, Events},
    source::{NEVER, Source},
    stats::Stats,
    wait::WaitFor,
    work::{Read, Work},
};

pub(crate) struct FollowLoop<Params, Prepare, Process, Values> {
    // Dropped first, because this waits for GPU work that uses the input.
    work: Work<Params, Process>,
    prepare: Prepare,
    input: Input,
    /// The memory of the input in the current tick.
    input_media: Media,
    /// Is empty until the source has a grain.
    next: Option<u64>,
    values: PhantomData<fn() -> Values>,
}

impl<Params, Prepare, Process, Values> FollowLoop<Params, Prepare, Process, Values>
where
    Params: Send,
    Prepare: FnMut(Tick, &Params, &Tables, &Assets) -> Values + Send,
    Process: Processor<Params, Values>,
{
    pub fn new(prepare: Prepare, work: Work<Params, Process>, input: Input, input_media: Media) -> Self {
        Self { work, prepare, input, input_media, next: None, values: PhantomData }
    }

    fn start(&mut self, index: u64) -> Result<()> {
        if self.work.outputs.iter().any(|output| output.head().is_some_and(|head| index <= head)) {
            self.next = Some(index + 1);
            self.work.stats.dropped += 1;
            return Ok(());
        }
        let source = self.input.connection().expect("the input is connected").source();
        let (tick, input_time) = (source.tick(index), source.last_write_time()?);
        let started = Instant::now();
        if !self.input.read(index, self.work.uploads.as_mut(), &mut self.input_media)? {
            return self.lose(index);
        }
        self.next = Some(index + 1);

        self.work.update_data(tick);
        let values = (self.prepare)(tick, self.work.params(tick), &self.work.tables, &self.work.assets);
        let media = std::slice::from_ref(&self.input_media);
        self.work.start(tick, &values, Read { media, statuses: &[InputStatus::LIVE], started, input_time })
    }

    /// Writes invalid grains or silence, so that readers of the outputs do not wait for them.
    fn lose(&mut self, index: u64) -> Result<()> {
        // MXL marks the grains that are skipped here as invalid when the next one is written, and replaces
        // samples with silence.
        let source = self.input.connection().expect("the input is connected").source();
        let newest = source.newest()?.unwrap_or(index);
        let oldest = (newest + 2).saturating_sub(source.capacity());
        let last = index.max(oldest.saturating_sub(1));
        self.work.stats.lost += last - index + 1;
        self.next = Some(last + 1);
        self.work.outputs.iter_mut().try_for_each(|output: &mut Output| output.skip(last))
    }
}

fn first_index(source: &mut dyn Source, head: Option<u64>) -> Result<u64> {
    // The flow is empty. This index is never reached, but the check finds a closed flow.
    let Some(newest) = source.newest()? else { return Ok(NEVER) };
    // After the last grain of the output, if the flow already existed.
    Ok(head.map_or(newest, |head| newest.max(head + 1)))
}

impl<Params, Prepare, Process, Values> Run<Params> for FollowLoop<Params, Prepare, Process, Values>
where
    Params: Send,
    Prepare: FnMut(Tick, &Params, &Tables, &Assets) -> Values + Send,
    Process: Processor<Params, Values>,
{
    fn run(&mut self, stopping: bool, events: &Events) -> Result<Progress> {
        loop {
            if let Some(index) = self.work.current() {
                if !self.work.is_finished()? {
                    return Ok(Progress::Wait(WaitFor::default()));
                }
                let intact = self.input.is_intact(index)?;
                self.work.commit::<Values>(intact)?;
            }
            if stopping {
                return Ok(Progress::Stopped);
            }

            if self.input.update() {
                self.next = None;
                events(self.input.connection_event());
            }
            if !self.work.update_assets(events) {
                return Ok(Progress::Wait(WaitFor::default()));
            }
            let Some(connection) = self.input.connection() else {
                return Ok(Progress::Wait(WaitFor::default()));
            };
            let source = connection.source();
            let notification = source.notification();
            let index = match self.next {
                Some(index) => index,
                None => first_index(source, self.work.head())?,
            };
            let availability = source.check(index)?;
            self.work.stats.dropped += source.take_dropped();
            match availability {
                Availability::Ready => {
                    self.start(index)?;
                    return Ok(Progress::Continue);
                }
                Availability::Pending => {
                    if index != NEVER {
                        self.next = Some(index);
                    }
                    return Ok(Progress::Wait(WaitFor { flow: Some(notification), timeout: None }));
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

    fn stats(&self) -> &Stats {
        &self.work.stats
    }
}
