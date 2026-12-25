use std::{mem::zeroed, path::PathBuf, ptr::null_mut, sync::Arc};

use mxl::Error as MxlError;

use crate::{
    Error, Grain, Result, Validity,
    mxl::{Instance, c_string},
    source::FlowSource,
    video::same_field,
};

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
    instance: Arc<Instance>,
    writer: mxl_sys::FlowWriter,
    directory: PathBuf,
    grain_count: usize,
    head: Option<u64>,
    /// The flow is from a writer that has crashed, and nothing has been written since.
    recovering: bool,
    open: Box<mxl_sys::GrainInfo>,
}

unsafe impl Send for FlowSink {}

impl FlowSink {
    pub fn create(instance: Arc<Instance>, definition: &serde_json::Value) -> Result<Self> {
        let flow_id =
            definition["id"].as_str().ok_or_else(|| Error::Unsupported("the flow definition has no id".into()))?;
        let text = c_string(&definition.to_string())?;
        let mut writer = null_mut();
        let mut config: mxl_sys::FlowConfigInfo = unsafe { zeroed() };
        let mut created = false;
        MxlError::from_status(unsafe {
            instance.api.create_flow_writer(
                instance.raw,
                text.as_ptr(),
                c"".as_ptr(),
                &mut writer,
                &mut config,
                &mut created,
            )
        })?;

        let mut sink = Self {
            directory: instance.flow_directory(flow_id),
            instance,
            writer,
            grain_count: unsafe { config.__bindgen_anon_1.discrete.grainCount } as usize,
            head: None,
            recovering: false,
            open: Box::new(unsafe { zeroed() }),
        };
        if !created {
            sink.recover(flow_id, definition)?;
        }
        Ok(sink)
    }

    fn recover(&mut self, flow_id: &str, definition: &serde_json::Value) -> Result<()> {
        let existing = self.instance.flow_definition(flow_id)?;
        if let Some(field) = FORMAT_FIELDS.iter().find(|field| !same_field(field, &existing, definition)) {
            return Err(Error::Unsupported(format!("the existing flow {flow_id} has another {field}")));
        }
        self.head = FlowSource::open(self.instance.clone(), flow_id)?.newest()?;
        self.recovering = true;
        Ok(())
    }

    /// The index of the last committed grain.
    pub fn head(&self) -> Option<u64> {
        self.head
    }

    pub fn grain_count(&self) -> usize {
        self.grain_count
    }

    pub fn directory(&self) -> &std::path::Path {
        &self.directory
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
        MxlError::from_status(unsafe {
            self.instance.api.flow_writer_open_grain(self.writer, index, &mut *self.open, &mut data)
        })?;
        Ok(Grain { index, slot: (index % self.grain_count as u64) as usize, data, size: self.open.grainSize as usize })
    }

    /// Commits the grain of the last call of `open`.
    pub fn commit(&mut self, validity: Validity) -> Result<()> {
        self.open.validSlices = self.open.totalSlices;
        match validity {
            Validity::Valid => self.open.flags &= !mxl_sys::MXL_GRAIN_FLAG_INVALID,
            Validity::Invalid => self.open.flags |= mxl_sys::MXL_GRAIN_FLAG_INVALID,
        }
        MxlError::from_status(unsafe { self.instance.api.flow_writer_commit_grain(self.writer, &*self.open) })?;
        self.head = Some(self.open.index);
        Ok(())
    }
}

impl Drop for FlowSink {
    fn drop(&mut self) {
        unsafe { self.instance.api.release_flow_writer(self.instance.raw, self.writer) };
    }
}
