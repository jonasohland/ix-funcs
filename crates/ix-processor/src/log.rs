//! Forwards the log statements of the C++ code to `tracing`.

use std::{
    ffi::{CStr, c_char},
    sync::{
        Once, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

use tracing_core::{
    Callsite, Event, Kind, Level, Metadata,
    callsite::{self, Identifier},
    dispatcher,
    field::{FieldSet, Value},
    subscriber::Interest,
};

use crate::ffi;

/// The call site of one C++ log statement. It is never freed, as with call sites in Rust.
struct NativeCallsite {
    interest: &'static AtomicU32,
    metadata: OnceLock<Metadata<'static>>,
}

impl Callsite for NativeCallsite {
    fn set_interest(&self, interest: Interest) {
        let interest = if interest.is_never() { ffi::IX_LOG_INTEREST_NEVER } else { ffi::IX_LOG_INTEREST_SOMETIMES };
        self.interest.store(interest, Ordering::Release);
    }

    fn metadata(&self) -> &Metadata<'_> {
        self.metadata.get().expect("the metadata is set before the registration")
    }
}

/// Is called when the first C function is called. Before that, C++ code logs to stderr.
pub fn forward_to_tracing() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let handler = ffi::ix_log_handler { register_site: Some(register_site), write: Some(write) };
        unsafe { ffi::ix_log_set_handler(&handler) };
    });
}

fn level(level: ffi::ix_log_level) -> Level {
    match level {
        ffi::IX_LOG_LEVEL_ERROR => Level::ERROR,
        ffi::IX_LOG_LEVEL_WARN => Level::WARN,
        ffi::IX_LOG_LEVEL_INFO => Level::INFO,
        ffi::IX_LOG_LEVEL_DEBUG => Level::DEBUG,
        _ => Level::TRACE,
    }
}

unsafe fn text(text: *const c_char) -> &'static str {
    unsafe { CStr::from_ptr(text) }.to_str().unwrap_or("invalid UTF-8")
}

// A panic in these functions aborts the process, because they are `extern "C"`.

unsafe extern "C" fn register_site(site: *mut ffi::ix_log_site) {
    let native = unsafe { &*site };
    let callsite: &'static NativeCallsite = Box::leak(Box::new(NativeCallsite {
        interest: unsafe { AtomicU32::from_ptr(&raw mut (*site).interest) },
        metadata: OnceLock::new(),
    }));
    let metadata = Metadata::new(
        "native event",
        unsafe { text(native.target) },
        level(native.level),
        Some(unsafe { text(native.file) }),
        Some(native.line),
        None,
        FieldSet::new(&["message"], Identifier(callsite)),
        Kind::EVENT,
    );
    callsite.metadata.set(metadata).expect("the metadata is set once");

    // Before the registration, because another thread can log as soon as the interest is set.
    unsafe { (*site).callsite = (&raw const *callsite).cast() };
    callsite::register(callsite);
}

unsafe extern "C" fn write(site: *const ffi::ix_log_site, message: *const c_char, length: usize) {
    let callsite: &'static NativeCallsite = unsafe { &*(*site).callsite.cast() };
    let metadata = callsite.metadata.get().expect("the site is registered");
    if !dispatcher::get_default(|dispatch| dispatch.enabled(metadata)) {
        return;
    }
    let message = String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(message.cast(), length) });
    let field = metadata.fields().field("message").expect("the field exists");
    Event::dispatch(
        metadata,
        &metadata.fields().value_set(&[(&field, Some(&format_args!("{message}") as &dyn Value))]),
    );
}
