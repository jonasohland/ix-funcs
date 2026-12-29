const SECOND: i128 = 1_000_000_000;

/// Converts between TAI times in nanoseconds and RTP timestamps that are counted from the PTP epoch.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    /// In Hz.
    pub rate: u32,
}

impl Clock {
    pub fn timestamp(self, time: i64) -> u32 {
        self.ticks(time) as u32
    }

    /// The first time with this timestamp, in the period of the timestamps around `near`.
    pub fn nearest_time(self, timestamp: u32, near: i64) -> i64 {
        let near = self.ticks(near);
        let ticks = near + i128::from(timestamp.wrapping_sub(near as u32) as i32);
        -(-ticks * SECOND).div_euclid(self.rate.into()) as i64
    }

    fn ticks(self, time: i64) -> i128 {
        (i128::from(time) * i128::from(self.rate)).div_euclid(SECOND)
    }
}

/// Frames per second. The frame with the index 0 starts at the PTP epoch, as in MXL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRate {
    pub numerator: u32,
    pub denominator: u32,
}

impl FrameRate {
    /// The duration of a frame in nanoseconds, rounded down.
    pub fn period(self) -> i64 {
        (SECOND * i128::from(self.denominator) / i128::from(self.numerator)) as i64
    }

    /// The start of the frame that is nearest to `time`.
    pub fn nearest_start(self, time: i64) -> i64 {
        let (numerator, period) = (i128::from(self.numerator), SECOND * i128::from(self.denominator));
        let index = (2 * i128::from(time) * numerator + period).div_euclid(2 * period);
        ((2 * index * period + numerator).div_euclid(2 * numerator)) as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIDEO: Clock = Clock { rate: 90_000 };
    /// In 2026.
    const TIME: i64 = 1_798_600_000_123_456_789;

    #[test]
    fn restores_a_time_from_a_timestamp() {
        for offset in [0, 1, 11_111, 11_112, 47_721_858_844_444] {
            let time = TIME + offset;
            for near in [time, time - 40_000_000_000_000 / 2, time + 40_000_000_000_000 / 2] {
                let restored = VIDEO.nearest_time(VIDEO.timestamp(time), near);
                assert!((0..11_112).contains(&(time - restored)), "{time} {restored}");
                assert_eq!(VIDEO.timestamp(restored), VIDEO.timestamp(time));
                assert_ne!(VIDEO.timestamp(restored - 1), VIDEO.timestamp(time));
            }
        }
    }

    #[test]
    fn a_timestamp_is_rounded_down() {
        assert_eq!(VIDEO.timestamp(0), 0);
        assert_eq!(VIDEO.timestamp(11_111), 0);
        assert_eq!(VIDEO.timestamp(11_112), 1);
        assert_eq!(VIDEO.timestamp((1 << 32) * SECOND as i64 / 90_000 + 11_112), 1);
    }

    #[test]
    fn finds_the_start_of_a_frame() {
        let rate = FrameRate { numerator: 60_000, denominator: 1001 };
        assert_eq!(rate.period(), 16_683_333);
        assert_eq!(rate.nearest_start(8_341_666), 0);
        assert_eq!(rate.nearest_start(8_341_667), 16_683_333);
        assert_eq!(rate.nearest_start(33_366_600), 33_366_667);
        let start = rate.nearest_start(TIME);
        assert!((TIME - start).abs() <= rate.period() / 2 + 1);
        assert_eq!(rate.nearest_start(start + 11_111), start);
    }
}
