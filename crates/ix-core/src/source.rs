use std::{mem::zeroed, path::PathBuf, ptr::null_mut, sync::Arc};

use mxl::Error as MxlError;

use crate::{
    Availability, Error, Grain, Result, Tick,
    layout::FlowCounter,
    mxl::{Instance, c_string},
    wait::Notification,
};

/// Reads the grains of an MXL flow. No function blocks.
pub struct FlowSource {
    instance: Arc<Instance>,
    reader: mxl_sys::FlowReader,
    counter: FlowCounter,
    directory: PathBuf,
    rate: mxl_sys::Rational,
    grain_count: usize,
}

unsafe impl Send for FlowSource {}

impl FlowSource {
    pub fn open(instance: Arc<Instance>, flow_id: &str) -> Result<Self> {
        let id = c_string(flow_id)?;
        let mut reader = null_mut();
        MxlError::from_status(unsafe {
            instance.api.create_flow_reader(instance.raw, id.as_ptr(), c"".as_ptr(), &mut reader)
        })?;

        let directory = instance.flow_directory(flow_id);
        let opened = Self::configure(&instance, reader, &directory);
        if opened.is_err() {
            unsafe { instance.api.release_flow_reader(instance.raw, reader) };
        }
        let (counter, rate, grain_count) = opened?;
        Ok(Self { instance, reader, counter, directory, rate, grain_count })
    }

    fn configure(
        instance: &Instance,
        reader: mxl_sys::FlowReader,
        directory: &std::path::Path,
    ) -> Result<(FlowCounter, mxl_sys::Rational, usize)> {
        let counter = FlowCounter::open(directory)?;
        let mut config: mxl_sys::FlowConfigInfo = unsafe { zeroed() };
        MxlError::from_status(unsafe { instance.api.flow_reader_get_config_info(reader, &mut config) })?;
        if config.common.format == mxl_sys::MXL_DATA_FORMAT_AUDIO {
            return Err(Error::Unsupported("the flow has no grains".into()));
        }
        let grain_count = unsafe { config.__bindgen_anon_1.discrete.grainCount } as usize;
        Ok((counter, config.common.grainRate, grain_count))
    }

    pub fn grain_count(&self) -> usize {
        self.grain_count
    }

    pub fn directory(&self) -> &std::path::Path {
        &self.directory
    }

    pub fn tick(&self, index: u64) -> Tick {
        Tick { index, time: self.instance.index_to_time(&self.rate, index) }
    }

    /// Is empty if nothing has been written to the flow yet.
    pub fn newest(&self) -> Result<Option<u64>> {
        Ok(Some(self.runtime()?.headIndex).filter(|index| *index != 0))
    }

    /// TAI time of the last commit in nanoseconds.
    pub fn last_write_time(&self) -> Result<u64> {
        Ok(self.runtime()?.lastWriteTime)
    }

    fn runtime(&self) -> Result<mxl_sys::FlowRuntimeInfo> {
        let mut runtime = unsafe { zeroed() };
        MxlError::from_status(unsafe { self.instance.api.flow_reader_get_runtime_info(self.reader, &mut runtime) })?;
        Ok(runtime)
    }

    /// Must be called before `check`, so that no change is missed.
    pub fn notification(&self) -> Notification {
        self.counter.notification()
    }

    pub fn check(&mut self, index: u64) -> Result<Availability> {
        Ok(self.read(index)?.0)
    }

    pub fn grain(&mut self, index: u64) -> Result<Option<Grain>> {
        Ok(self.read(index)?.1)
    }

    fn read(&mut self, index: u64) -> Result<(Availability, Option<Grain>)> {
        let mut info: mxl_sys::GrainInfo = unsafe { zeroed() };
        let mut data = null_mut();
        let status =
            unsafe { self.instance.api.flow_reader_get_grain_non_blocking(self.reader, index, &mut info, &mut data) };
        let availability = match MxlError::from_status(status) {
            // After a writer crash, the ring buffer can have an older grain in this position.
            Ok(()) if info.index != index || info.flags & mxl_sys::MXL_GRAIN_FLAG_INVALID != 0 => Availability::Lost,
            Ok(()) => Availability::Ready,
            Err(MxlError::OutOfRangeTooEarly | MxlError::Timeout) => Availability::Pending,
            Err(MxlError::OutOfRangeTooLate) => Availability::Lost,
            Err(MxlError::FlowInvalid) => Availability::Closed,
            Err(error) => return Err(error.into()),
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

impl Drop for FlowSource {
    fn drop(&mut self) {
        unsafe { self.instance.api.release_flow_reader(self.instance.raw, self.reader) };
    }
}
