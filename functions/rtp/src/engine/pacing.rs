use std::time::{Duration, Instant};

use ix_rtp::{FrameRate, Now};

use super::TICK;

/// The part of the frame period in which the packets are sent. It is the part of the active lines in a signal with
/// 1125 lines, as in SMPTE ST 2110-21.
const ACTIVE_PART: f64 = 1080.0 / 1125.0;
/// A time that is later than the offset and this value is wrong, so the frame is sent at once.
const MAX_FUTURE: Duration = Duration::from_secs(1);

pub struct Pacing {
    pub offset: Duration,
    /// The time in which the packets of a frame are sent.
    duration: Duration,
    /// The time between the last packet of a frame and the first one of the next.
    pause: Duration,
}

pub struct Schedule {
    start: Instant,
    duration: Duration,
    pause: Duration,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Deviation {
    Late(Duration),
    TooEarly(Duration),
}

impl Pacing {
    pub fn new(offset: Duration, frame_rate: FrameRate) -> Self {
        let period = Duration::from_nanos(frame_rate.period() as u64);
        let duration = period.mul_f64(ACTIVE_PART);
        Self { offset, duration, pause: period - duration }
    }

    pub fn schedule(&self, presentation_time: i64, now: Now) -> (Schedule, Option<Deviation>) {
        let time = i128::from(presentation_time) + self.offset.as_nanos() as i128 - i128::from(now.tai);
        let delay = Duration::from_nanos(u64::try_from(-time).unwrap_or(0));
        let time = Duration::from_nanos(u64::try_from(time).unwrap_or(0));
        // A late frame is sent faster, so that the following ones are not late too.
        let duration = self.duration.saturating_sub(delay).max(self.duration / 2);
        if time > self.offset + MAX_FUTURE {
            return (Schedule { start: now.monotonic, duration, pause: self.pause }, Some(Deviation::TooEarly(time)));
        }
        let schedule = Schedule { start: now.monotonic + time, duration, pause: self.pause };
        (schedule, (delay > TICK).then_some(Deviation::Late(delay)))
    }
}

impl Schedule {
    pub fn due(&self, count: usize, now: Instant) -> Option<usize> {
        let elapsed = now.checked_duration_since(self.start)?;
        let due = (elapsed.as_secs_f64() / self.duration.as_secs_f64() * count as f64) as usize + 1;
        Some(due.min(count))
    }

    /// A path that has not sent all packets until then loses the others. It must not delay the next frame, because the
    /// other path can still work.
    pub fn has_expired(&self, now: Instant) -> bool {
        now >= self.start + self.duration + self.pause
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: FrameRate = FrameRate { numerator: 50, denominator: 1 };
    const OFFSET: Duration = Duration::from_millis(5);
    const TIME: i64 = 1_798_600_000_000_000_000;

    fn schedule(delay_us: i64) -> (Schedule, Option<Deviation>, Instant) {
        let now = Now { monotonic: Instant::now(), tai: TIME + 5_000_000 + delay_us * 1000 };
        let (schedule, deviation) = Pacing::new(OFFSET, RATE).schedule(TIME, now);
        (schedule, deviation, now.monotonic)
    }

    #[test]
    fn distributes_the_packets_over_the_active_part() {
        let (schedule, deviation, now) = schedule(-1000);
        let start = now + Duration::from_millis(1);
        assert_eq!(deviation, None);
        assert_eq!(schedule.due(192, now), None);
        for (time_us, due) in [(0, 1), (99, 1), (150, 2), (9650, 97), (19_150, 192), (30_000, 192)] {
            assert_eq!(schedule.due(192, start + Duration::from_micros(time_us)), Some(due), "{time_us}");
        }
        assert!(!schedule.has_expired(start + Duration::from_micros(19_999)));
        assert!(schedule.has_expired(start + Duration::from_micros(20_000)));
    }

    #[test]
    fn sends_late_frames_faster() {
        for (delay_us, duration_us, is_late) in
            [(0, 19_200, false), (250, 18_950, false), (251, 18_949, true), (4200, 15_000, true), (50_000, 9600, true)]
        {
            let (schedule, deviation, now) = schedule(delay_us);
            assert_eq!((schedule.start, schedule.duration), (now, Duration::from_micros(duration_us)));
            assert_eq!(deviation, is_late.then_some(Deviation::Late(Duration::from_micros(delay_us as u64))));
        }
    }

    #[test]
    fn sends_frames_with_a_wrong_time_at_once() {
        let (schedule, deviation, now) = schedule(-1_005_000);
        assert_eq!((schedule.start, deviation), (now + Duration::from_micros(1_005_000), None));
        let (schedule, deviation, now) = self::schedule(-1_005_001);
        assert_eq!((schedule.start, deviation), (now, Some(Deviation::TooEarly(Duration::from_micros(1_005_001)))));
    }

    #[test]
    fn a_blocked_path_does_not_delay_the_next_frame() {
        let pacing = Pacing::new(OFFSET, RATE);
        let start = Now { monotonic: Instant::now(), tai: TIME + 5_000_000 };
        let (first, _) = pacing.schedule(TIME, start);
        // The first tick after the end of the first frame.
        let time = Duration::from_micros(20_200);
        let now = Now { monotonic: start.monotonic + time, tai: start.tai + time.as_nanos() as i64 };
        assert!(first.has_expired(now.monotonic));
        let (_, deviation) = pacing.schedule(TIME + RATE.period(), now);
        assert_eq!(deviation, None);
    }
}
