use std::{ptr::null, sync::atomic::AtomicU32};

/// Wakes the waiting threads of all processes.
pub(crate) fn wake_all(futex: &AtomicU32) {
    unsafe {
        libc::syscall(libc::SYS_futex, futex.as_ptr(), libc::FUTEX_WAKE, i32::MAX, null::<()>(), null::<()>(), 0)
    };
}
