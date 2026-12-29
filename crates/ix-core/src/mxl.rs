//! Access to an MXL domain.

use std::{
    ffi::CString,
    path::{Path, PathBuf},
    sync::Arc,
};

use mxl::Error as MxlError;

use crate::{Error, Result};

/// Set by the Nix build, because MXL is loaded at run time.
const LIBRARY: &str = match option_env!("IX_MXL_LIBRARY") {
    Some(path) => path,
    None => "libmxl.so",
};

pub struct Instance {
    pub(crate) api: Arc<mxl_sys::libmxl>,
    pub(crate) raw: mxl_sys::Instance,
    domain: PathBuf,
}

// MXL instances can be used from several threads.
unsafe impl Send for Instance {}
unsafe impl Sync for Instance {}

impl Instance {
    pub fn open(domain: impl AsRef<Path>) -> Result<Arc<Self>> {
        let domain = domain.as_ref().to_path_buf();
        let api = mxl::load_api(LIBRARY)?;
        let path = c_string(&domain.to_string_lossy())?;
        let raw = unsafe { api.create_instance(path.as_ptr(), c"".as_ptr()) };
        if raw.is_null() {
            return Err(Error::Unsupported(format!("cannot open the MXL domain {}", domain.display())));
        }
        Ok(Arc::new(Self { api, raw, domain }))
    }

    pub fn flow_definition(&self, flow_id: &str) -> Result<serde_json::Value> {
        let id = c_string(flow_id)?;
        let mut size = 0;
        let read =
            |buffer: *mut _, size: &mut usize| unsafe { self.api.get_flow_def(self.raw, id.as_ptr(), buffer, size) };
        let status = read(std::ptr::null_mut(), &mut size);
        if status != mxl_sys::MXL_ERR_INVALID_ARG {
            MxlError::from_status(status)?;
        }
        let mut buffer = vec![0_u8; size];
        MxlError::from_status(read(buffer.as_mut_ptr().cast(), &mut size))?;
        let end = buffer.iter().position(|byte| *byte == 0).unwrap_or(buffer.len());
        Ok(serde_json::from_slice(&buffer[..end])?)
    }

    /// TAI time in nanoseconds.
    pub fn time(&self) -> u64 {
        unsafe { self.api.get_time() }
    }

    pub(crate) fn index_to_time(&self, rate: &mxl_sys::Rational, index: u64) -> u64 {
        unsafe { self.api.index_to_timestamp(rate, index) }
    }

    pub(crate) fn domain(&self) -> &Path {
        &self.domain
    }

    pub(crate) fn flow_directory(&self, flow_id: &str) -> PathBuf {
        self.domain.join(format!("{flow_id}.mxl-flow"))
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe { self.api.destroy_instance(self.raw) };
    }
}

pub(crate) fn c_string(text: &str) -> Result<CString> {
    CString::new(text).map_err(|error| MxlError::from(error).into())
}
