use std::{mem::zeroed, path::Path, ptr::null_mut, sync::Arc};

use mxl::Error as MxlError;

use crate::{Grain, Result, Validity, flow::Writer, mxl::Instance};

/// Must be equal if the flow already exists.
const FORMAT_FIELDS: [&str; 7] = [
    "media_type",
    "frame_width",
    "frame_height",
    "grain_rate",
    "colorspace",
    "transfer_characteristic",
    "component_range",
];

/// Writes the grains of an MXL flow.
pub struct FlowSink {
    writer: Writer,
    grain_count: usize,
    head: Option<u64>,
    /// The flow is from a writer that has crashed, and nothing has been written since.
    recovering: bool,
    open: Box<mxl_sys::GrainInfo>,
}

unsafe impl Send for FlowSink {}

impl FlowSink {
    pub fn create(instance: Arc<Instance>, definition: &serde_json::Value) -> Result<Self> {
        let writer = Writer::create(instance, definition, "", &FORMAT_FIELDS)?;
        Ok(Self {
            grain_count: unsafe { writer.config.__bindgen_anon_1.discrete.grainCount } as usize,
            head: writer.old_head,
            recovering: writer.old_head.is_some(),
            open: Box::new(unsafe { zeroed() }),
            writer,
        })
    }

    /// The index of the last committed grain.
    pub fn head(&self) -> Option<u64> {
        self.head
    }

    pub fn grain_count(&self) -> usize {
        self.grain_count
    }

    pub fn directory(&self) -> &Path {
        &self.writer.directory
    }

    /// Returns `None` for an index that is not after the head, because MXL would move the
    /// head backwards.
    pub fn open(&mut self, index: u64) -> Result<Option<Grain>> {
        if let Some(head) = self.head {
            if index <= head {
                return Ok(None);
            }
            if std::mem::take(&mut self.recovering) {
                // MXL then marks the grains between this one and the next as invalid.
                let first = (head + 1).max(index.saturating_sub(self.grain_count as u64 - 1));
                if first < index {
                    self.open_grain(first)?;
                    self.commit(Validity::Invalid)?;
                }
            }
        }
        self.open_grain(index).map(Some)
    }

    fn open_grain(&mut self, index: u64) -> Result<Grain> {
        let mut data = null_mut();
        let Writer { instance, raw, .. } = &self.writer;
        MxlError::from_status(unsafe { instance.api.flow_writer_open_grain(*raw, index, &mut *self.open, &mut data) })?;
        Ok(Grain { index, slot: (index % self.grain_count as u64) as usize, data, size: self.open.grainSize as usize })
    }

    /// Commits the grain of the last call of `open`.
    pub fn commit(&mut self, validity: Validity) -> Result<()> {
        self.open.validSlices = self.open.totalSlices;
        match validity {
            Validity::Valid => self.open.flags &= !mxl_sys::MXL_GRAIN_FLAG_INVALID,
            Validity::Invalid => self.open.flags |= mxl_sys::MXL_GRAIN_FLAG_INVALID,
        }
        let Writer { instance, raw, .. } = &self.writer;
        MxlError::from_status(unsafe { instance.api.flow_writer_commit_grain(*raw, &*self.open) })?;
        self.head = Some(self.open.index);
        Ok(())
    }
}
