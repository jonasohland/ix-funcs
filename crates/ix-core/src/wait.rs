//! Waiting for several futexes.

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use crate::{Error, Result};

const FUTEX_32: u32 = 2;
const FUTEX_PRIVATE: u32 = 128;

/// The address of a counter, and the value that it had when it was read.
#[derive(Clone, Copy, Debug)]
pub struct Notification {
    pub address: *const u32,
    pub value: u32,
}

/// What a loop needs to continue. The thread also waits for its own counter.
#[derive(Clone, Copy, Debug, Default)]
pub struct WaitFor {
    pub flow: Option<Notification>,
}

/// Incremented for everything except new media in a flow, such as finished GPU work.
#[derive(Clone, Default)]
pub struct ThreadCounter(Arc<AtomicU32>);

impl ThreadCounter {
    pub fn shared(&self) -> Arc<AtomicU32> {
        self.0.clone()
    }

    pub fn load(&self) -> u32 {
        self.0.load(Ordering::Acquire)
    }

    /// Lets the loop run again.
    pub fn wake(&self) {
        self.0.fetch_add(1, Ordering::Release);
        let operation = libc::FUTEX_WAKE | libc::FUTEX_PRIVATE_FLAG;
        unsafe { libc::syscall(libc::SYS_futex, self.0.as_ptr(), operation, i32::MAX) };
    }

    /// Returns when the counter or the flow has changed, after the timeout, or on a signal.
    pub fn wait(&self, value: u32, wait_for: WaitFor, timeout: Duration) -> Result<()> {
        #[repr(C)]
        #[derive(Default)]
        struct Waiter {
            value: u64,
            address: u64,
            flags: u32,
            reserved: u32,
        }

        let mut waiters = [
            Waiter {
                value: value.into(),
                address: self.0.as_ptr() as u64,
                flags: FUTEX_32 | FUTEX_PRIVATE,
                reserved: 0,
            },
            Waiter::default(),
        ];
        let mut count = 1;
        if let Some(flow) = wait_for.flow {
            waiters[1] =
                Waiter { value: flow.value.into(), address: flow.address as u64, flags: FUTEX_32, reserved: 0 };
            count = 2;
        }

        let mut deadline = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut deadline) };
        let nanoseconds = deadline.tv_nsec as u64 + u64::from(timeout.subsec_nanos());
        deadline.tv_sec += (timeout.as_secs() + nanoseconds / 1_000_000_000) as libc::time_t;
        deadline.tv_nsec = (nanoseconds % 1_000_000_000) as libc::c_long;

        let status = unsafe {
            libc::syscall(libc::SYS_futex_waitv, waiters.as_ptr(), count, 0, &deadline, libc::CLOCK_MONOTONIC)
        };
        if status < 0 {
            let error = io::Error::last_os_error();
            if !matches!(error.raw_os_error(), Some(libc::EAGAIN | libc::EINTR | libc::ETIMEDOUT)) {
                return Err(Error::Io("futex_waitv".into(), error));
            }
        }
        Ok(())
    }
}
