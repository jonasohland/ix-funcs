use std::sync::atomic::AtomicU64;

use crate::{Error, Result, exchange::Exchange};

/// The maximum number of old sets that are kept for a loop that is behind or has no input.
const MAX_KEPT: usize = 128;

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

    fn position(&self, time: u64) -> usize {
        self.0.partition_point(|(start, _)| *start <= time).saturating_sub(1)
    }

    pub(crate) fn at(&self, time: u64) -> &Params {
        &self.0[self.position(time)].1
    }
}

impl<Params: Clone> Schedule<Params> {
    /// Uses `new` from its first time on and the sets of this schedule before it. Sets that are not
    /// needed at or after `progress` are removed.
    pub(crate) fn followed_by(&self, new: &Self, progress: u64) -> Self {
        let end = self.0.partition_point(|(start, _)| *start < new.0[0].0);
        let first = self.position(progress).max(end.saturating_sub(MAX_KEPT)).min(end);
        Self(self.0[first..end].iter().chain(&new.0).cloned().collect())
    }
}

/// Passes schedules to a loop.
pub(crate) struct ScheduleLink<Params> {
    pub incoming: Exchange<Schedule<Params>>,
    /// The time of the last tick of the loop, or 0.
    pub progress: AtomicU64,
}

impl<Params> Default for ScheduleLink<Params> {
    fn default() -> Self {
        Self { incoming: Exchange::default(), progress: AtomicU64::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schedule(sets: &[(u64, u32)]) -> Schedule<u32> {
        Schedule::new(sets.to_vec()).unwrap()
    }

    #[test]
    fn keeps_the_old_sets_before_the_first_new_one() {
        let old = schedule(&[(0, 1), (10, 2), (20, 3), (30, 4)]);
        assert_eq!(old.followed_by(&schedule(&[(25, 5)]), 0).0, [(0, 1), (10, 2), (20, 3), (25, 5)]);
        assert_eq!(old.followed_by(&schedule(&[(25, 5)]), 12).0, [(10, 2), (20, 3), (25, 5)]);
        assert_eq!(old.followed_by(&schedule(&[(20, 5)]), 12).0, [(10, 2), (20, 5)]);
        assert_eq!(old.followed_by(&schedule(&[(20, 5)]), 40).0, [(20, 5)]);
        assert_eq!(old.followed_by(&schedule(&[(0, 5)]), 12).0, [(0, 5)]);
    }

    #[test]
    fn applies_quick_changes_to_a_loop_that_is_behind() {
        let mut current = schedule(&[(0, 0)]);
        for time in 1..=100 {
            current = current.followed_by(&schedule(&[(time, time as u32)]), time.saturating_sub(5));
            assert_eq!(*current.at(time.saturating_sub(4)), time.saturating_sub(4) as u32);
            assert!(current.0.len() <= 7);
        }
    }

    #[test]
    fn limits_the_old_sets_of_a_loop_without_ticks() {
        let mut current = schedule(&[(0, 0)]);
        for time in 1..=1000 {
            current = current.followed_by(&schedule(&[(time, 0)]), 0);
        }
        assert_eq!(current.0.len(), MAX_KEPT + 1);
    }
}
