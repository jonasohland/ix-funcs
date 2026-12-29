//! Conversions between the indexes of a rate and TAI times.

use std::sync::Arc;

use ix_proto::v1::native::ix_rational;

use crate::{Tick, mxl::Instance};

pub(crate) struct Rate {
    raw: mxl_sys::Rational,
    mxl: Arc<Instance>,
}

impl Rate {
    pub fn new(rate: ix_rational, mxl: Arc<Instance>) -> Self {
        let raw = mxl_sys::Rational { numerator: rate.numerator.into(), denominator: rate.denominator.into() };
        Self { raw, mxl }
    }

    pub fn raw(&self) -> &mxl_sys::Rational {
        &self.raw
    }

    /// TAI time in nanoseconds.
    pub fn now(&self) -> u64 {
        self.mxl.time()
    }

    pub fn tick(&self, index: u64) -> Tick {
        Tick { index, time: self.mxl.index_to_time(&self.raw, index) }
    }

    /// The index with the nearest time.
    pub fn nearest_index(&self, time: u64) -> u64 {
        let denominator = self.raw.denominator as u128 * 1_000_000_000;
        ((u128::from(time) * self.raw.numerator as u128 + denominator / 2) / denominator) as u64
    }

    /// The first index whose time is not before `time`.
    pub fn first_index_at(&self, time: u64) -> u64 {
        let index = u128::from(time) * self.raw.numerator as u128 / (self.raw.denominator as u128 * 1_000_000_000);
        // The time of an index is rounded to nanoseconds.
        (index.saturating_sub(1) as u64..).find(|index| self.tick(*index).time >= time).expect("the range has no end")
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Position {
    /// The grain of the source.
    pub index: u64,
    /// From 0 to 1, between this grain and the next.
    pub phase: f32,
}

/// The grain of a flow that contains the time of an index of a loop. `mxlTimestampToIndex` rounds to the
/// nearest grain, which may not be due yet.
pub(crate) fn position(index: u64, from: &mxl_sys::Rational, to: &mxl_sys::Rational) -> Position {
    let numerator = u128::from(index) * to.numerator as u128 * from.denominator as u128;
    let denominator = to.denominator as u128 * from.numerator as u128;
    let phase = (numerator % denominator) as f64 / denominator as f64;
    Position { index: (numerator / denominator) as u64, phase: phase as f32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rational(numerator: i64, denominator: i64) -> mxl_sys::Rational {
        mxl_sys::Rational { numerator, denominator }
    }

    #[test]
    fn a_position_is_the_grain_that_contains_the_time() {
        let at = |index, from, to| {
            let position = position(index, &from, &to);
            (position.index, position.phase)
        };
        assert_eq!(at(1001, rational(50, 1), rational(50, 1)), (1001, 0.0));
        assert_eq!(at(1001, rational(50, 1), rational(100, 2)), (1001, 0.0));
        assert_eq!(at(1001, rational(50, 1), rational(25, 1)), (500, 0.5));
        assert_eq!(at(1001, rational(25, 1), rational(50, 1)), (2002, 0.0));
        assert_eq!(at(1001, rational(60_000, 1001), rational(60, 1)), (1002, 0.001));
        // The current time as an index.
        assert_eq!(at(106_000_000_001, rational(60_000, 1001), rational(30_000, 1001)), (53_000_000_000, 0.5));
    }
}
