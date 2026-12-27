use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use crate::{
    Result,
    adaptive::{Adaptive, Change},
    input::AlignedInput,
    mxl::Instance,
    running::{Event, Events},
};

/// The time between the TAI time of an index and its deadline, if nothing else is configured.
pub const DEFAULT_DEADLINE_OFFSET: Duration = Duration::from_millis(100);

fn nanoseconds(duration: Duration) -> u64 {
    duration.as_nanos().try_into().unwrap_or(u64::MAX)
}

#[derive(Clone)]
pub(crate) struct DeadlineOffset(Arc<AtomicU64>);

impl DeadlineOffset {
    pub fn new(offset: Duration) -> Self {
        Self(Arc::new(nanoseconds(offset).into()))
    }

    pub fn set(&self, offset: Duration) {
        self.0.store(nanoseconds(offset), Ordering::Relaxed);
    }

    fn nanoseconds(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

pub(crate) struct Deadline {
    configured: DeadlineOffset,
    /// Is empty for a `timeline` loop, which waits for all inputs until the deadline offset.
    adaptive: Option<Adaptive>,
}

impl Deadline {
    pub fn fixed(configured: DeadlineOffset) -> Self {
        Self { configured, adaptive: None }
    }

    pub fn adaptive(maximum: DeadlineOffset, input_count: usize) -> Self {
        Self { configured: maximum, adaptive: Some(Adaptive::new(input_count)) }
    }

    pub fn flow_changed(&mut self, input: usize) {
        if let Some(adaptive) = &mut self.adaptive {
            adaptive.forget(input);
        }
    }

    pub fn add_processing(&mut self, duration: Duration) {
        if let Some(adaptive) = &mut self.adaptive {
            adaptive.add_processing(nanoseconds(duration));
        }
    }

    /// Returns the time between the tick and its deadline.
    pub fn select_offset(
        &mut self,
        inputs: &mut [AlignedInput],
        is_skipped: impl Fn(usize) -> bool,
        mxl: &Instance,
        events: &Events,
    ) -> Result<u64> {
        let max = self.configured.nanoseconds();
        let Some(adaptive) = &mut self.adaptive else { return Ok(max) };
        for (position, input) in inputs.iter_mut().enumerate() {
            let newest = input.newest()?;
            let name = || input.name().into();
            match adaptive.observe(position, mxl.time(), max, newest) {
                Some(Change::Late) => events(Event::Late { input: name() }),
                Some(Change::OnTime) => events(Event::OnTime { input: name() }),
                None => {}
            }
        }
        Ok(adaptive.select_offset(max, is_skipped))
    }

    pub fn waits_for(&self, input: usize) -> bool {
        self.adaptive.as_ref().is_none_or(|adaptive| adaptive.waits_for(input))
    }

    pub fn skip_offset(&self) -> u64 {
        let offset = self.configured.nanoseconds();
        self.adaptive.as_ref().map_or(offset, |adaptive| adaptive.skip_offset(offset))
    }
}
