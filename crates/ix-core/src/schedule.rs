use crate::{Error, Result};

/// Complete parameter sets, ordered by the TAI time in nanoseconds at which they take effect.
#[derive(Clone, Debug)]
pub struct Schedule<Params>(Vec<(u64, Params)>);

impl<Params> Schedule<Params> {
    /// The first set is also used before its time.
    pub fn new(sets: Vec<(u64, Params)>) -> Result<Self> {
        if sets.is_empty() {
            return Err(Error::Setup("the schedule is empty".into()));
        }
        if !sets.is_sorted_by(|(a, _), (b, _)| a < b) {
            return Err(Error::Setup("the times in the schedule are not in ascending order".into()));
        }
        Ok(Self(sets))
    }

    pub fn constant(params: Params) -> Self {
        Self(vec![(0, params)])
    }

    pub(crate) fn at(&self, time: u64) -> &Params {
        let after = self.0.partition_point(|(start, _)| *start <= time);
        &self.0[after.saturating_sub(1)].1
    }
}
