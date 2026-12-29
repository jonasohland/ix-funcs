use crate::{Clock, FrameRate};

/// The origin of the presentation times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeSource {
    /// The timestamps are PTP times.
    Timestamp,
    /// The first packet of a stream sets the time. The following times have the distances of the timestamps, until
    /// the difference to the arrival is longer than a frame.
    Arrival,
}

pub(crate) struct PresentationClock {
    source: TimeSource,
    clock: Clock,
    frame_rate: FrameRate,
    /// The difference between the arrival and the time of the timestamp, for `TimeSource::Arrival`.
    offset: Option<i64>,
}

impl PresentationClock {
    pub fn new(source: TimeSource, clock: Clock, frame_rate: FrameRate) -> Self {
        Self { source, clock, frame_rate, offset: None }
    }

    pub fn set_source(&mut self, source: TimeSource) {
        self.source = source;
        self.forget_offset();
    }

    pub fn forget_offset(&mut self) {
        self.offset = None;
    }

    pub fn time(&mut self, timestamp: u32, arrival: i64) -> i64 {
        match self.source {
            TimeSource::Timestamp => self.time_of_timestamp(timestamp, arrival),
            TimeSource::Arrival => self.time_of_arrival(timestamp, arrival),
        }
    }

    fn time_of_timestamp(&self, timestamp: u32, arrival: i64) -> i64 {
        let time = self.clock.nearest_time(timestamp, arrival);
        // A timestamp has less precision than the time of a frame. Some senders round it to the nearest value.
        let start = self.frame_rate.nearest_start(time);
        let difference = self.clock.timestamp(start).wrapping_sub(timestamp) as i32;
        if difference.abs() <= 1 { start } else { time }
    }

    fn time_of_arrival(&mut self, timestamp: u32, arrival: i64) -> i64 {
        let offset = *self.offset.get_or_insert_with(|| arrival - self.clock.nearest_time(timestamp, arrival));
        let time = self.clock.nearest_time(timestamp, arrival - offset) + offset;
        if (arrival - time).abs() <= self.frame_rate.period() {
            return time;
        }
        self.offset = Some(arrival - self.clock.nearest_time(timestamp, arrival));
        arrival
    }
}
