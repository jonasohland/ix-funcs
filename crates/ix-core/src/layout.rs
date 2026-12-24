//! Internal file layout of MXL 1.1. All code that depends on it is in this file.

use std::{
    fs::OpenOptions,
    os::fd::AsRawFd,
    path::Path,
    ptr::{NonNull, null_mut},
    sync::atomic::{AtomicU32, Ordering},
};

use crate::{Error, Result, wait::Notification};

/// The notification counter follows `mxlFlowInfo` and the inode.
const COUNTER_OFFSET: usize = size_of::<mxl_sys::FlowInfo>() + size_of::<u64>();
const _: () = assert!(COUNTER_OFFSET == 2056);

const PAYLOAD_OFFSET: usize = 8192;

pub(crate) struct Mapping {
    address: NonNull<u8>,
    size: usize,
}

unsafe impl Send for Mapping {}

impl Mapping {
    fn new(path: &Path, writable: bool) -> Result<Self> {
        let error = |error| Error::Io(path.display().to_string(), error);
        let file = OpenOptions::new().read(true).write(writable).open(path).map_err(error)?;
        let size = file.metadata().map_err(error)?.len() as usize;
        let protection = libc::PROT_READ | if writable { libc::PROT_WRITE } else { 0 };
        let address = unsafe { libc::mmap(null_mut(), size, protection, libc::MAP_SHARED, file.as_raw_fd(), 0) };
        if address == libc::MAP_FAILED {
            return Err(error(std::io::Error::last_os_error()));
        }
        Ok(Self { address: NonNull::new(address.cast()).expect("mmap returned an address"), size })
    }

    #[cfg(feature = "gpu")]
    pub fn address(&self) -> *mut u8 {
        self.address.as_ptr()
    }

    #[cfg(feature = "gpu")]
    pub fn size(&self) -> usize {
        self.size
    }

    #[cfg(feature = "gpu")]
    pub fn payload(&self) -> *mut u8 {
        unsafe { self.address.as_ptr().add(PAYLOAD_OFFSET) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.address.as_ptr().cast(), self.size) };
    }
}

/// The counter that MXL increments when a flow has new media.
pub(crate) struct FlowCounter(Mapping);

impl FlowCounter {
    pub fn open(directory: &Path) -> Result<Self> {
        let mapping = Mapping::new(&directory.join("data"), false)?;
        let info = unsafe { mapping.address.cast::<mxl_sys::FlowInfo>().as_ref() };
        if mapping.size < COUNTER_OFFSET + size_of::<u32>() || info.size as usize != size_of::<mxl_sys::FlowInfo>() {
            return Err(Error::Unsupported("the layout of the flow is not known".into()));
        }
        Ok(Self(mapping))
    }

    pub fn notification(&self) -> Notification {
        let address = unsafe { self.0.address.as_ptr().add(COUNTER_OFFSET) }.cast::<u32>();
        let value = unsafe { AtomicU32::from_ptr(address) }.load(Ordering::Acquire);
        Notification { address, value }
    }
}

/// Maps all grains of a flow with write access, ordered by their position in the ring buffer.
#[cfg_attr(not(feature = "gpu"), allow(dead_code))]
pub(crate) fn map_grains(directory: &Path, count: usize, payload_size: usize) -> Result<Vec<Mapping>> {
    let error = |error| Error::Io(directory.display().to_string(), error);
    let mut grains = Vec::with_capacity(count);
    for entry in std::fs::read_dir(directory.join("grains")).map_err(error)? {
        let path = entry.map_err(error)?.path();
        if let Some(slot) = path.extension().and_then(|text| text.to_str()?.parse::<usize>().ok()) {
            grains.push((slot, Mapping::new(&path, true)?));
        }
    }
    grains.sort_by_key(|(slot, _)| *slot);
    let complete = grains.len() == count
        && grains
            .iter()
            .enumerate()
            .all(|(position, (slot, mapping))| position == *slot && mapping.size >= PAYLOAD_OFFSET + payload_size);
    if !complete {
        return Err(Error::Unsupported("the layout of the grain files is not known".into()));
    }
    Ok(grains.into_iter().map(|(_, mapping)| mapping).collect())
}
