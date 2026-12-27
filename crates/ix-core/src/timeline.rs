//! The loops that run for each index of a rate and align their inputs.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{
    Assets, Result, Tables, Tick,
    adaptive::{Adaptive, Change},
    input::{AlignedInput, Arrival},
    processor::{InputState, InputStatus, Media, Processor},
    running::{Event, Events, nanoseconds},
    setup::InputId,
    stats::Stats,
    time::Rate,
    wait::WaitFor,
    work::{Progress, Read, Run, Work},
};

/// The time between the TAI time of an index and its deadline, if nothing else is configured.
pub const DEFAULT_DEADLINE_OFFSET: Duration = Duration::from_millis(100);

/// The inputs of a `timeline` or `adaptive` loop in one tick.
pub struct Inputs(Vec<Selection>);

struct Selection {
    id: InputId,
    skipped: bool,
}

impl Inputs {
    pub(crate) fn new(ids: &[InputId]) -> Self {
        Self(ids.iter().map(|&id| Selection { id, skipped: false }).collect())
    }

    /// The loop does not wait for this input in this tick and does not copy it. The processor gets a black
    /// frame. Panics if the input does not belong to the loop.
    pub fn skip(&mut self, input: InputId) {
        let selection = self.0.iter_mut().find(|selection| selection.id == input);
        selection.expect("the input belongs to the loop").skipped = true;
    }
}

/// A tick that waits for its inputs.
struct Prepared<Values> {
    tick: Tick,
    values: Values,
}

pub(crate) struct TimelineLoop<Params, Prepare, Process, Values> {
    // Dropped first, because this waits for GPU work that uses the inputs.
    work: Work<Params, Process>,
    prepare: Prepare,
    inputs: Vec<AlignedInput>,
    selected: Inputs,
    rate: Rate,
    /// In nanoseconds.
    deadline_offset: Arc<AtomicU64>,
    /// Is empty for a `timeline` loop, which waits for all inputs until the deadline offset.
    adaptive: Option<Adaptive>,
    /// The frames of the inputs in the current tick.
    media: Vec<Media>,
    statuses: Vec<InputStatus>,
    /// Is empty before the first tick, and while tables or assets are missing.
    next: Option<u64>,
    prepared: Option<Prepared<Values>>,
}

impl<Params, Prepare, Process, Values> TimelineLoop<Params, Prepare, Process, Values>
where
    Params: Send,
    Prepare: FnMut(Tick, &Params, &Tables, &Assets, &mut Inputs) -> Values + Send,
    Process: Processor<Params, Values>,
{
    pub fn new(
        work: Work<Params, Process>,
        prepare: Prepare,
        inputs: Vec<AlignedInput>,
        selected: Inputs,
        rate: Rate,
        deadline_offset: Arc<AtomicU64>,
        is_adaptive: bool,
    ) -> Self {
        let count = inputs.len();
        Self {
            work,
            prepare,
            inputs,
            selected,
            rate,
            deadline_offset,
            adaptive: is_adaptive.then(|| Adaptive::new(count)),
            media: Vec::with_capacity(count),
            statuses: Vec::with_capacity(count),
            next: None,
            prepared: None,
        }
    }

    fn offset(&self) -> u64 {
        self.deadline_offset.load(Ordering::Relaxed)
    }

    /// The first index that is not too old. In a `timeline` loop, this is the first one whose deadline has not
    /// passed.
    fn next_index(&mut self, now: u64) -> u64 {
        let Some(next) = self.next else {
            let first = self.rate.first_index_at(now);
            return self.work.head().map_or(first, |head| first.max(head + 1));
        };
        let offset = self.offset();
        let offset = self.adaptive.as_ref().map_or(offset, |adaptive| adaptive.skip_offset(offset));
        if self.rate.tick(next).time.saturating_add(offset) >= now {
            return next;
        }
        let index = self.rate.first_index_at(now.saturating_sub(offset)).max(next);
        self.work.stats.skipped += index - next;
        index
    }

    /// Prepares the next tick. Returns what the loop has to wait for if it cannot begin yet.
    fn begin(&mut self, events: &Events) -> Option<WaitFor> {
        if !self.work.update_assets(events) {
            self.next = None;
            return Some(WaitFor::default());
        }
        let now = self.work.mxl.time();
        let index = self.next_index(now);
        self.next = Some(index);
        let tick = self.rate.tick(index);
        if now < tick.time {
            return Some(WaitFor { flow: None, timeout: Some(Duration::from_nanos(tick.time - now)) });
        }

        self.work.update_data(tick);
        self.selected.0.iter_mut().for_each(|selection| selection.skipped = false);
        let Work { tables, assets, .. } = &self.work;
        let values = (self.prepare)(tick, self.work.params(tick), tables, assets, &mut self.selected);
        self.prepared = Some(Prepared { tick, values });
        None
    }

    /// Returns the time between the tick and its deadline.
    fn select_offset(&mut self, events: &Events) -> Result<u64> {
        let max = self.offset();
        let Some(adaptive) = &mut self.adaptive else { return Ok(max) };
        for (position, input) in self.inputs.iter_mut().enumerate() {
            let newest = input.newest()?;
            let name = || input.name().into();
            match adaptive.observe(position, self.work.mxl.time(), max, newest) {
                Some(Change::Late) => events(Event::Late { input: name() }),
                Some(Change::OnTime) => events(Event::OnTime { input: name() }),
                None => {}
            }
        }
        Ok(adaptive.select_offset(max, |position| self.selected.0[position].skipped))
    }

    /// Returns what the loop has to wait for if an input has no grain yet and the deadline has not passed.
    fn wait_for_inputs(&mut self, tick: Tick, events: &Events) -> Result<Option<WaitFor>> {
        let deadline = tick.time.saturating_add(self.select_offset(events)?);
        let mut wait_for = None;
        for (position, (input, selection)) in self.inputs.iter_mut().zip(&self.selected.0).enumerate() {
            let is_awaited =
                !selection.skipped && self.adaptive.as_ref().is_none_or(|adaptive| adaptive.waits_for(position));
            // An input that is skipped is also checked, so that a closed flow is opened again.
            match input.check(tick.index, self.rate.raw(), selection.skipped)? {
                Arrival::Pending(notification) if is_awaited && wait_for.is_none() => {
                    let left = deadline.saturating_sub(self.work.mxl.time());
                    if left > 0 {
                        let timeout = Some(Duration::from_nanos(left));
                        wait_for = Some(WaitFor { flow: Some(notification), timeout });
                    }
                }
                Arrival::Closed { flow_id } => events(Event::Closed { input: input.name().into(), flow_id }),
                Arrival::Ready | Arrival::Pending(_) | Arrival::Missing => {}
            }
        }
        Ok(wait_for)
    }

    fn start(&mut self, Prepared { tick, values }: Prepared<Values>) -> Result<()> {
        let started = Instant::now();
        self.work.stats.add_delay(self.work.mxl.time().saturating_sub(tick.time) as f32 / 1e3);
        let mut input_time = None;
        self.media.clear();
        self.statuses.clear();
        for (input, selection) in self.inputs.iter_mut().zip(&self.selected.0) {
            let (frame, status) = if selection.skipped {
                input.skip()
            } else {
                input.read(tick, self.rate.raw(), self.work.uploads.as_mut())?
            };
            match status.state {
                InputState::Live => input_time = input_time.max(input.last_write_time()?),
                InputState::Repeated | InputState::Replaced => self.work.stats.replaced += 1,
                InputState::Skipped | InputState::Unconnected => {}
            }
            self.media.push(Media::Video(frame));
            self.statuses.push(status);
        }
        self.next = Some(tick.index + 1);
        self.work.start(tick, &values, Read { media: &self.media, statuses: &self.statuses, started, input_time })
    }

    fn finish(&mut self) -> Result<()> {
        let mut intact = true;
        for input in &mut self.inputs {
            intact &= input.is_intact()?;
        }
        let processing = self.work.commit(intact)?;
        if let Some(adaptive) = &mut self.adaptive {
            adaptive.add_processing(nanoseconds(processing));
        }
        Ok(())
    }
}

impl<Params, Prepare, Process, Values> Run<Params> for TimelineLoop<Params, Prepare, Process, Values>
where
    Params: Send,
    Prepare: FnMut(Tick, &Params, &Tables, &Assets, &mut Inputs) -> Values + Send,
    Process: Processor<Params, Values>,
    Values: Send,
{
    fn run(&mut self, stopping: bool, events: &Events) -> Result<Progress> {
        if self.work.current().is_some() {
            if !self.work.is_finished()? {
                return Ok(Progress::Wait(WaitFor::default()));
            }
            self.finish()?;
        }
        if stopping {
            return Ok(Progress::Stopped);
        }

        for (position, input) in self.inputs.iter_mut().enumerate() {
            if let Some(event) = input.update()? {
                if let Some(adaptive) = &mut self.adaptive {
                    adaptive.forget(position);
                }
                events(event);
            }
        }
        if self.prepared.is_none()
            && let Some(wait_for) = self.begin(events)
        {
            return Ok(Progress::Wait(wait_for));
        }
        let tick = self.prepared.as_ref().expect("the tick has begun").tick;
        if let Some(wait_for) = self.wait_for_inputs(tick, events)? {
            return Ok(Progress::Wait(wait_for));
        }
        let prepared = self.prepared.take().expect("the tick has begun");
        self.start(prepared)?;
        Ok(Progress::Continue)
    }

    fn stats(&self) -> &Stats {
        &self.work.stats
    }
}
