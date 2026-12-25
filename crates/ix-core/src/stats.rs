use std::fmt;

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
    pub(crate) fn new() -> Self {
        Self {
            processing: Vec::with_capacity(TIMING_COUNT),
            latency: Vec::with_capacity(TIMING_COUNT),
            ..Self::default()
        }
    }

    pub(crate) fn add(&mut self, processing: f32, latency: f32) {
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
