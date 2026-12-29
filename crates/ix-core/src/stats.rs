use std::fmt;

const TIMING_COUNT: usize = 1024;

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub grains: u64,
    /// Input grains that were marked as invalid or were overwritten before the loop read them.
    pub lost: u64,
    /// Input grains that were overwritten during the processing.
    pub overwritten: u64,
    /// Ticks in which the processor could not use an input, for example a damaged codestream.
    pub rejected: u64,
    /// Grains for which the output was already ahead, and frames of a packet flow with a time that is before the
    /// expected one or too far in the future.
    pub dropped: u64,
    /// Input grains that a `timeline` or `adaptive` loop has replaced with an older one or with black.
    pub replaced: u64,
    /// Ticks that a `timeline` or `adaptive` loop has skipped because it was behind.
    pub skipped: u64,
    /// Microseconds from the start of the processing to the commit, for the last grains.
    processing: Vec<f32>,
    /// Microseconds from the commit of the input to the commit of the output. Is empty for audio.
    latency: Vec<f32>,
    /// Microseconds from the TAI time of a tick to its start. Is empty for `follow` loops.
    delay: Vec<f32>,
}

impl Stats {
    pub(crate) fn new() -> Self {
        Self {
            processing: Vec::with_capacity(TIMING_COUNT),
            latency: Vec::with_capacity(TIMING_COUNT),
            delay: Vec::with_capacity(TIMING_COUNT),
            ..Self::default()
        }
    }

    pub(crate) fn add(&mut self, processing: f32, latency: Option<f32>) {
        let position = self.grains as usize % TIMING_COUNT;
        store(&mut self.processing, position, processing);
        if let Some(latency) = latency {
            store(&mut self.latency, position, latency);
        }
        self.grains += 1;
    }

    /// Must be called before `add` for the same tick.
    pub(crate) fn add_delay(&mut self, delay: f32) {
        store(&mut self.delay, self.grains as usize % TIMING_COUNT, delay);
    }

    /// Median and maximum of the processing time in microseconds.
    pub fn processing(&self) -> Option<(f32, f32)> {
        summary(&self.processing)
    }

    /// Median and maximum of the latency in microseconds.
    pub fn latency(&self) -> Option<(f32, f32)> {
        summary(&self.latency)
    }

    /// Median and maximum of the time from the TAI time of a tick to its start in microseconds.
    pub fn delay(&self) -> Option<(f32, f32)> {
        summary(&self.delay)
    }
}

fn store(values: &mut Vec<f32>, position: usize, value: f32) {
    if values.len() < TIMING_COUNT {
        values.push(value);
    } else {
        values[position] = value;
    }
}

fn summary(values: &[f32]) -> Option<(f32, f32)> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f32::total_cmp);
    Some((*sorted.get(sorted.len() / 2)?, *sorted.last()?))
}

impl fmt::Display for Stats {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Self { grains, lost, overwritten, rejected, dropped, replaced, skipped, .. } = self;
        write!(f, "{grains} grains, {lost} lost, {overwritten} overwritten, {rejected} rejected, {dropped} dropped")?;
        write!(f, ", {replaced} replaced, {skipped} skipped")?;
        if let Some((median, max)) = self.processing() {
            write!(f, ", processing: median {median:.0} us, max {max:.0} us")?;
        }
        if let Some((median, max)) = self.latency() {
            write!(f, ", input commit to output commit: median {median:.0} us, max {max:.0} us")?;
        }
        if let Some((median, max)) = self.delay() {
            write!(f, ", time of the index to start: median {median:.0} us, max {max:.0} us")?;
        }
        Ok(())
    }
}
