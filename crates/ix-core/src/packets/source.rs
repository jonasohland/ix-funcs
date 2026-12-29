use std::{cmp::Ordering, sync::Arc};

use ix_packet_flow::{Error as FlowError, Read, Reader};

use super::{CodedVideo, CodedVideoInfo};
use crate::{
    Availability, Result, Tick,
    mxl::Instance,
    source::{NEVER, Source},
    time::Rate,
    wait::Notification,
};

/// A frame with a later time than now and this value is skipped. Otherwise a single wrong time would stop the output
/// until this time, because the frames after it have lower indexes. In nanoseconds.
const MAX_FUTURE: u64 = 1_000_000_000;

/// Reads the frames of a packet flow in their order. The index of a frame is the one of the grain with the nearest
/// time.
pub(crate) struct PacketSource {
    reader: Reader,
    rate: Rate,
    /// The next frame, if it is known.
    next: Option<Next>,
    /// The index of the frame before it.
    last: Option<u64>,
    dropped: u64,
}

#[derive(Clone, Copy)]
struct Next {
    index: u64,
    commit_time: u64,
}

impl PacketSource {
    /// Fails if the flow is not the one that `video` describes.
    pub fn open(instance: Arc<Instance>, flow_id: &str, video: &CodedVideo) -> Result<Self> {
        let reader = Reader::open(instance.domain(), flow_id)?;
        video.check(&CodedVideoInfo::from_definition(reader.definition())?)?;
        Ok(Self { reader, rate: Rate::new(video.format.rate, instance), next: None, last: None, dropped: 0 })
    }

    /// Copies the next frame to the start of the buffer, and returns its size. Returns nothing if the frame was
    /// overwritten or does not fit.
    pub fn read(&mut self, buffer: &mut [u8]) -> Result<Option<usize>> {
        let result = self.reader.read_to(buffer);
        self.finish_next();
        match result {
            Ok((Read::Entry(_), size)) => Ok(Some(size)),
            Ok(_) | Err(FlowError::TooLarge { .. } | FlowError::Damaged(_)) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn skip(&mut self) {
        // After an error, the next call of `peek` has the same one.
        let _ = self.reader.skip();
        self.dropped += 1;
    }

    fn finish_next(&mut self) {
        if let Some(next) = self.next.take() {
            self.last = Some(next.index);
        }
    }

    /// Finds the next frame. Returns `Ready` if there is one.
    fn find_next(&mut self) -> Result<Availability> {
        let mut is_closed = false;
        while self.next.is_none() {
            match self.reader.peek() {
                Ok(Read::Entry(entry)) => {
                    let time = entry.info.presentation_time.try_into().unwrap_or(0);
                    if time > self.rate.now() + MAX_FUTURE {
                        self.skip();
                        continue;
                    }
                    self.next = Some(Next { index: self.index_at(time), commit_time: entry.commit_time });
                }
                Ok(Read::Lost) => {}
                Ok(Read::Pending) if is_closed => return Ok(Availability::Closed),
                // The last frames can be committed before the flow is closed, so there is another check.
                Ok(Read::Pending) if self.reader.is_closed() => is_closed = true,
                Ok(Read::Pending) => return Ok(Availability::Pending),
                // The reader cannot continue after a damaged entry.
                Ok(Read::Closed) | Err(FlowError::Damaged(_)) => return Ok(Availability::Closed),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(Availability::Ready)
    }

    /// The times can be in the middle between two grains, and their differences are not exact. The index after the
    /// last one is therefore also used if its time is not the nearest one, but at most 3/4 of a period away.
    fn index_at(&self, time: u64) -> u64 {
        if let Some(expected) = self.last.map(|last| last + 1) {
            let expected_time = self.rate.tick(expected).time;
            let period = self.rate.tick(expected + 1).time - expected_time;
            if time.abs_diff(expected_time) <= period / 4 * 3 {
                return expected;
            }
        }
        self.rate.nearest_index(time)
    }
}

impl Source for PacketSource {
    fn tick(&self, index: u64) -> Tick {
        self.rate.tick(index)
    }

    /// The next frame, because the frames after it are read in their order.
    fn newest(&mut self) -> Result<Option<u64>> {
        self.find_next()?;
        Ok(self.next.map(|next| next.index))
    }

    fn capacity(&self) -> u64 {
        2
    }

    fn last_write_time(&self) -> Result<Option<u64>> {
        Ok(self.next.map(|next| next.commit_time))
    }

    fn take_dropped(&mut self) -> u64 {
        std::mem::take(&mut self.dropped)
    }

    fn notification(&self) -> Notification {
        let ix_packet_flow::Notification { address, value } = self.reader.notification();
        Notification { address, value }
    }

    /// Skips the frames before the index.
    fn check(&mut self, index: u64) -> Result<Availability> {
        loop {
            let availability = self.find_next()?;
            let Some(next) = self.next else { return Ok(availability) };
            if index == NEVER {
                return Ok(Availability::Pending);
            }
            match next.index.cmp(&index) {
                Ordering::Equal => return Ok(Availability::Ready),
                Ordering::Greater => return Ok(Availability::Lost),
                Ordering::Less => {
                    self.skip();
                    self.finish_next();
                }
            }
        }
    }
}
