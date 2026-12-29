use std::{
    io,
    ptr::null,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

/// The address of the counter of a flow, and the value that it had when it was read. It can be passed to
/// `futex_waitv` without the flag for private futexes.
#[derive(Clone, Copy, Debug)]
pub struct Notification {
    /// Is valid as long as the reader exists.
    pub address: *const u32,
    pub value: u32,
}

impl Notification {
    pub(crate) fn new(futex: &AtomicU32) -> Self {
        Self { address: futex.as_ptr(), value: futex.load(Ordering::Acquire) }
    }

    /// Returns when the counter has another value, after the timeout, or on a signal.
    pub(crate) fn wait(&self, timeout: Duration) -> io::Result<()> {
        let timeout = libc::timespec {
            tv_sec: timeout.as_secs().try_into().unwrap_or(libc::time_t::MAX),
            tv_nsec: timeout.subsec_nanos().into(),
        };
        let status = unsafe {
            libc::syscall(libc::SYS_futex, self.address, libc::FUTEX_WAIT, self.value, &timeout, null::<()>(), 0)
        };
        if status < 0 {
            let error = io::Error::last_os_error();
            if !matches!(error.raw_os_error(), Some(libc::EAGAIN | libc::EINTR | libc::ETIMEDOUT)) {
                return Err(error);
            }
        }
        Ok(())
    }
}

/// Wakes the waiting threads of all processes.
pub(crate) fn wake_all(futex: &AtomicU32) {
    unsafe {
        libc::syscall(libc::SYS_futex, futex.as_ptr(), libc::FUTEX_WAKE, i32::MAX, null::<()>(), null::<()>(), 0)
    };
}
