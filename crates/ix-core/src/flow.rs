//! The parts of MXL readers and writers that are the same for grains and samples.

use std::{
    mem::zeroed,
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::Arc,
};

use mxl::Error as MxlError;

use crate::{
    Error, Result, Tick,
    layout::FlowCounter,
    mxl::{Instance, c_string},
    video::same_field,
    wait::Notification,
};

pub(crate) struct Reader {
    pub instance: Arc<Instance>,
    pub raw: mxl_sys::FlowReader,
    pub config: mxl_sys::FlowConfigInfo,
    pub directory: PathBuf,
    counter: FlowCounter,
}

unsafe impl Send for Reader {}

impl Reader {
    pub fn open(instance: Arc<Instance>, flow_id: &str) -> Result<Self> {
        let id = c_string(flow_id)?;
        let mut raw = null_mut();
        MxlError::from_status(unsafe {
            instance.api.create_flow_reader(instance.raw, id.as_ptr(), c"".as_ptr(), &mut raw)
        })?;

        let directory = instance.flow_directory(flow_id);
        let opened = Self::configure(&instance, raw, &directory);
        if opened.is_err() {
            unsafe { instance.api.release_flow_reader(instance.raw, raw) };
        }
        let (counter, config) = opened?;
        Ok(Self { instance, raw, config, directory, counter })
    }

    fn configure(
        instance: &Instance,
        raw: mxl_sys::FlowReader,
        directory: &Path,
    ) -> Result<(FlowCounter, mxl_sys::FlowConfigInfo)> {
        let counter = FlowCounter::open(directory)?;
        let mut config: mxl_sys::FlowConfigInfo = unsafe { zeroed() };
        MxlError::from_status(unsafe { instance.api.flow_reader_get_config_info(raw, &mut config) })?;
        Ok((counter, config))
    }

    pub fn is_audio(&self) -> bool {
        self.config.common.format == mxl_sys::MXL_DATA_FORMAT_AUDIO
    }

    pub fn tick(&self, rate: &mxl_sys::Rational, index: u64) -> Tick {
        Tick { index, time: self.instance.index_to_time(rate, index) }
    }

    /// The head index of the flow. Is empty if nothing has been written yet.
    pub fn head(&self) -> Result<Option<u64>> {
        Ok(Some(self.runtime()?.headIndex).filter(|index| *index != 0))
    }

    pub fn runtime(&self) -> Result<mxl_sys::FlowRuntimeInfo> {
        let mut runtime = unsafe { zeroed() };
        MxlError::from_status(unsafe { self.instance.api.flow_reader_get_runtime_info(self.raw, &mut runtime) })?;
        Ok(runtime)
    }

    pub fn notification(&self) -> Notification {
        self.counter.notification()
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        unsafe { self.instance.api.release_flow_reader(self.instance.raw, self.raw) };
    }
}

pub(crate) struct Writer {
    pub instance: Arc<Instance>,
    pub raw: mxl_sys::FlowWriter,
    pub config: mxl_sys::FlowConfigInfo,
    pub directory: PathBuf,
    /// The head index if the flow is from a writer that has crashed.
    pub old_head: Option<u64>,
}

unsafe impl Send for Writer {}

impl Writer {
    /// Creates a flow, or continues an existing one if `format_fields` are equal in both definitions.
    pub fn create(
        instance: Arc<Instance>,
        definition: &serde_json::Value,
        options: &str,
        format_fields: &[&str],
    ) -> Result<Self> {
        let flow_id =
            definition["id"].as_str().ok_or_else(|| Error::Unsupported("the flow definition has no id".into()))?;
        let (text, options) = (c_string(&definition.to_string())?, c_string(options)?);
        let mut raw = null_mut();
        let mut config: mxl_sys::FlowConfigInfo = unsafe { zeroed() };
        let mut created = false;
        MxlError::from_status(unsafe {
            instance.api.create_flow_writer(
                instance.raw,
                text.as_ptr(),
                options.as_ptr(),
                &mut raw,
                &mut config,
                &mut created,
            )
        })?;

        let directory = instance.flow_directory(flow_id);
        let mut writer = Self { instance, raw, config, directory, old_head: None };
        if !created {
            writer.recover(flow_id, definition, format_fields)?;
        }
        Ok(writer)
    }

    fn recover(&mut self, flow_id: &str, definition: &serde_json::Value, format_fields: &[&str]) -> Result<()> {
        let existing = self.instance.flow_definition(flow_id)?;
        if let Some(field) = format_fields.iter().find(|field| !same_field(field, &existing, definition)) {
            return Err(Error::Unsupported(format!("the existing flow {flow_id} has another {field}")));
        }
        self.old_head = Reader::open(self.instance.clone(), flow_id)?.head()?;
        Ok(())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        unsafe { self.instance.api.release_flow_writer(self.instance.raw, self.raw) };
    }
}
