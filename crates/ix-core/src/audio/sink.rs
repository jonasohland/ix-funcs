use std::{mem::zeroed, sync::Arc};

use mxl::Error as MxlError;
use serde_json::json;

use super::AudioBuffer;
use crate::{Error, Result, flow::Writer, mxl::Instance};

/// Must be equal if the flow already exists.
const FORMAT_FIELDS: [&str; 4] = ["media_type", "bit_depth", "sample_rate", "channel_count"];

/// Writes an MXL flow with samples in blocks, see `AudioSource`.
pub struct AudioSink {
    writer: Writer,
    block_size: u64,
    channel_count: usize,
    /// The maximum number of samples in one commit.
    max_length: u64,
    /// The index after the last committed sample.
    end: Option<u64>,
    /// The flow is from a writer that has crashed, and nothing has been written since.
    recovering: bool,
}

impl AudioSink {
    pub fn create(instance: Arc<Instance>, definition: &serde_json::Value, block_size: u32) -> Result<Self> {
        // By default, MXL wakes the readers only once for each 10 ms.
        let options = json!({"maxCommitBatchSizeHint": block_size, "maxSyncBatchSizeHint": block_size});
        let writer = Writer::create(instance, definition, &options.to_string(), &FORMAT_FIELDS)?;
        let config = unsafe { writer.config.__bindgen_anon_1.continuous };
        let max_length = config.bufferLength / 2;
        if block_size == 0 || block_size > max_length {
            return Err(Error::Setup(format!("the flow cannot have blocks of {block_size} samples")));
        }
        Ok(Self {
            block_size: block_size.into(),
            channel_count: config.channelCount as usize,
            max_length: max_length.into(),
            end: writer.old_head,
            recovering: writer.old_head.is_some(),
            writer,
        })
    }

    /// The last block that has committed samples.
    pub fn head(&self) -> Option<u64> {
        self.end.map(|end| end.div_ceil(self.block_size) - 1)
    }

    /// Commits a block. Returns false for a block that is not after the head. MXL has no invalid samples,
    /// so the blocks between the head and this one have silence.
    pub fn write(&mut self, index: u64, block: &AudioBuffer) -> Result<bool> {
        assert_eq!(
            (block.channel_count(), block.block_size() as u64),
            (self.channel_count, self.block_size),
            "the buffer has another format than the flow"
        );
        self.write_block(index, Some(block))
    }

    pub fn write_silence(&mut self, index: u64) -> Result<bool> {
        self.write_block(index, None)
    }

    fn write_block(&mut self, index: u64, block: Option<&AudioBuffer>) -> Result<bool> {
        let start = index * self.block_size;
        if let Some(end) = self.end {
            if start < end {
                return Ok(false);
            }
            // MXL only replaces the samples after a commit of the same writer with silence.
            if std::mem::take(&mut self.recovering) {
                let first = end.max(start.saturating_sub(self.max_length));
                if first < start {
                    self.commit(first, start, None)?;
                }
            }
        }
        self.commit(start, start + self.block_size, block)?;
        Ok(true)
    }

    /// Writes silence if `block` is empty.
    fn commit(&mut self, start: u64, end: u64, block: Option<&AudioBuffer>) -> Result<()> {
        let mut slices: mxl_sys::MutableWrappedMultiBufferSlice = unsafe { zeroed() };
        let Writer { instance, raw, .. } = &self.writer;
        MxlError::from_status(unsafe {
            instance.api.flow_writer_open_samples(*raw, end, (end - start) as usize, &mut slices)
        })?;
        for position in 0..self.channel_count {
            let mut offset = 0;
            for fragment in &slices.base.fragments {
                let target = unsafe { fragment.pointer.cast::<u8>().add(position * slices.stride) };
                match block {
                    Some(block) => {
                        let source = block.channel(position).as_ptr().cast::<u8>();
                        unsafe { target.copy_from_nonoverlapping(source.add(offset), fragment.size) };
                    }
                    None => unsafe { target.write_bytes(0, fragment.size) },
                }
                offset += fragment.size;
            }
        }
        MxlError::from_status(unsafe { instance.api.flow_writer_commit_samples(*raw) })?;
        self.end = Some(end);
        Ok(())
    }
}
