use std::{
    mem::zeroed,
    slice::from_raw_parts_mut,
    sync::{
        Arc,
        atomic::{Ordering, fence},
    },
};

use super::{AudioBuffer, SAMPLE_RATE};
use crate::{
    Availability, Error, Result, Tick,
    flow::Reader,
    mxl::Instance,
    source::{Source, availability},
    wait::Notification,
};

/// Reads an MXL flow with samples in blocks. The block `k` begins with the sample `k * block_size`,
/// counted from the TAI epoch.
pub struct AudioSource {
    reader: Reader,
    block_size: u64,
    block_rate: mxl_sys::Rational,
    channel_count: usize,
    capacity: u64,
}

impl AudioSource {
    /// `block_size` cannot be 0.
    pub fn open(instance: Arc<Instance>, flow_id: &str, block_size: u32) -> Result<Self> {
        let reader = Reader::open(instance, flow_id)?;
        if !reader.is_audio() {
            return Err(Error::Format("the flow has no samples".into()));
        }
        let config = unsafe { reader.config.__bindgen_anon_1.continuous };
        // MXL only allows access to one half of the ring buffer.
        let capacity = u64::from(config.bufferLength / 2 / block_size);
        if capacity < 2 {
            return Err(Error::Format(format!("the flow is too short for blocks of {block_size} samples")));
        }
        Ok(Self {
            reader,
            block_size: block_size.into(),
            block_rate: mxl_sys::Rational { numerator: SAMPLE_RATE.into(), denominator: block_size.into() },
            channel_count: config.channelCount as usize,
            capacity,
        })
    }

    pub fn channel_count(&self) -> usize {
        self.channel_count
    }

    /// Copies a block. The buffer has undefined samples if the result is not `Ready`. It must have the
    /// block size and the number of channels of this source.
    pub fn read(&mut self, index: u64, target: &mut AudioBuffer) -> Result<Availability> {
        assert_eq!(
            (target.channel_count(), target.block_size() as u64),
            (self.channel_count, self.block_size),
            "the buffer has another format than the flow"
        );
        let (availability, slices) = self.slices(index)?;
        if availability != Availability::Ready {
            return Ok(availability);
        }
        for (position, channel) in target.channels_mut().enumerate() {
            let mut channel = as_bytes(channel);
            for fragment in &slices.base.fragments {
                let (part, rest) = channel.split_at_mut(fragment.size);
                let source = unsafe { fragment.pointer.cast::<u8>().add(position * slices.stride) };
                unsafe { source.copy_to_nonoverlapping(part.as_mut_ptr(), part.len()) };
                channel = rest;
            }
        }
        // The writer can have overwritten samples during the copy.
        fence(Ordering::Acquire);
        self.check(index)
    }

    fn slices(&self, index: u64) -> Result<(Availability, mxl_sys::WrappedMultiBufferSlice)> {
        let mut slices = unsafe { zeroed() };
        let Reader { instance, raw, .. } = &self.reader;
        // MXL uses the index after the last sample.
        let end = index.saturating_add(1).saturating_mul(self.block_size);
        let status = unsafe {
            instance.api.flow_reader_get_samples_non_blocking(*raw, end, self.block_size as usize, &mut slices)
        };
        Ok((availability(status)?, slices))
    }
}

fn as_bytes(samples: &mut [f32]) -> &mut [u8] {
    // All bytes are valid samples.
    unsafe { from_raw_parts_mut(samples.as_mut_ptr().cast(), size_of_val(samples)) }
}

impl Source for AudioSource {
    fn tick(&self, index: u64) -> Tick {
        self.reader.tick(&self.block_rate, index)
    }

    /// The newest complete block.
    fn newest(&mut self) -> Result<Option<u64>> {
        Ok(self.reader.head()?.and_then(|head| (head / self.block_size).checked_sub(1)))
    }

    fn capacity(&self) -> u64 {
        self.capacity
    }

    fn last_write_time(&self) -> Result<Option<u64>> {
        Ok(None)
    }

    fn notification(&self) -> Notification {
        self.reader.notification()
    }

    fn check(&mut self, index: u64) -> Result<Availability> {
        Ok(self.slices(index)?.0)
    }
}
