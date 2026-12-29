use std::{mem::zeroed, path::Path, ptr::null_mut, sync::Arc};

use mxl::Error as MxlError;

use crate::{
    Availability, Error, Grain, Result, Tick,
    flow::Reader,
    mxl::Instance,
    time::{Position, position},
    wait::Notification,
};

/// An index that no source reaches. A check of it finds a closed flow.
pub(crate) const NEVER: u64 = u64::MAX;

/// What a loop follows. An index is a grain of a video flow or a block of an audio flow. No function
/// blocks.
pub trait Source: Send {
    fn tick(&self, index: u64) -> Tick;

    /// Is empty if nothing has been written to the flow yet.
    fn newest(&mut self) -> Result<Option<u64>>;

    /// The number of the newest indexes that can be read. With 2, only the newest one is safe, because the writer
    /// can have begun the one after it.
    fn capacity(&self) -> u64;

    /// TAI time of the last commit in nanoseconds. Is empty for audio, because MXL does not set it. For a packet
    /// flow, this is the commit of the next frame.
    fn last_write_time(&self) -> Result<Option<u64>>;

    /// The number of frames that the source has skipped since the last call because of their time.
    fn take_dropped(&mut self) -> u64 {
        0
    }

    /// Must be called before `check`, so that no change is missed.
    fn notification(&self) -> Notification;

    fn check(&mut self, index: u64) -> Result<Availability>;
}

/// Reads the grains of an MXL flow.
pub struct FlowSource {
    reader: Reader,
    grain_count: usize,
}

impl FlowSource {
    pub fn open(instance: Arc<Instance>, flow_id: &str) -> Result<Self> {
        let reader = Reader::open(instance, flow_id)?;
        if reader.is_audio() {
            return Err(Error::Format("the flow has no grains".into()));
        }
        let grain_count = unsafe { reader.config.__bindgen_anon_1.discrete.grainCount } as usize;
        Ok(Self { reader, grain_count })
    }

    pub fn grain_count(&self) -> usize {
        self.grain_count
    }

    pub fn directory(&self) -> &Path {
        &self.reader.directory
    }

    /// The grain that contains the time of an index of a loop with this rate.
    pub(crate) fn position(&self, index: u64, rate: &mxl_sys::Rational) -> Position {
        position(index, rate, &self.reader.config.common.grainRate)
    }

    pub fn grain(&mut self, index: u64) -> Result<Option<Grain>> {
        Ok(self.read(index)?.1)
    }

    fn read(&mut self, index: u64) -> Result<(Availability, Option<Grain>)> {
        let mut info: mxl_sys::GrainInfo = unsafe { zeroed() };
        let mut data = null_mut();
        let Reader { instance, raw, .. } = &self.reader;
        let status = unsafe { instance.api.flow_reader_get_grain_non_blocking(*raw, index, &mut info, &mut data) };
        let availability = match availability(status)? {
            // After a writer crash, the ring buffer can have an older grain in this position.
            Availability::Ready if info.index != index || info.flags & mxl_sys::MXL_GRAIN_FLAG_INVALID != 0 => {
                Availability::Lost
            }
            // A new writer does not mark the grains before its first one, so they look like unfinished ones.
            Availability::Pending if self.reader.head()?.is_some_and(|head| index < head) => Availability::Lost,
            availability => availability,
        };
        let grain = (availability == Availability::Ready).then(|| Grain {
            index,
            slot: (index % self.grain_count as u64) as usize,
            data,
            size: info.grainSize as usize,
        });
        Ok((availability, grain))
    }
}

impl Source for FlowSource {
    fn tick(&self, index: u64) -> Tick {
        self.reader.tick(&self.reader.config.common.grainRate, index)
    }

    fn newest(&mut self) -> Result<Option<u64>> {
        self.reader.head()
    }

    fn capacity(&self) -> u64 {
        self.grain_count as u64
    }

    fn last_write_time(&self) -> Result<Option<u64>> {
        Ok(Some(self.reader.runtime()?.lastWriteTime))
    }

    fn notification(&self) -> Notification {
        self.reader.notification()
    }

    fn check(&mut self, index: u64) -> Result<Availability> {
        Ok(self.read(index)?.0)
    }
}

pub(crate) fn availability(status: mxl_sys::Status) -> Result<Availability> {
    match MxlError::from_status(status) {
        Ok(()) => Ok(Availability::Ready),
        Err(MxlError::OutOfRangeTooEarly | MxlError::Timeout) => Ok(Availability::Pending),
        Err(MxlError::OutOfRangeTooLate) => Ok(Availability::Lost),
        Err(MxlError::FlowInvalid) => Ok(Availability::Closed),
        Err(error) => Err(error.into()),
    }
}
