use std::{
    ffi::c_void,
    ptr::{NonNull, null_mut},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

use crate::{Result, call, ffi};

/// A position in the work of a stream.
pub struct Event(NonNull<ffi::ix_event>);

unsafe impl Send for Event {}

impl Event {
    pub fn new(gpu: i32) -> Result<Self> {
        let mut handle = null_mut();
        call(|error| unsafe { ffi::ix_event_create(gpu, &mut handle, error) })?;
        Ok(Self(NonNull::new(handle).expect("ix_event_create returned an event")))
    }

    pub fn as_ptr(&self) -> *mut ffi::ix_event {
        self.0.as_ptr()
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe { ffi::ix_event_destroy(self.0.as_ptr()) }
    }
}

/// A CUDA stream with a counter for finished work. Dropping it waits for the work.
pub struct Stream {
    handle: NonNull<ffi::ix_stream>,
    completion: NonNull<ffi::ix_completion>,
    signals: u32,
    _wake: Arc<AtomicU32>,
}

unsafe impl Send for Stream {}

impl Stream {
    /// `wake` is incremented after each signal, with a wake-up of the threads that wait for it.
    pub fn new(gpu: i32, wake: Arc<AtomicU32>) -> Result<Self> {
        let mut handle = null_mut();
        call(|error| unsafe { ffi::ix_stream_create(gpu, &mut handle, error) })?;
        let completion = Box::new(ffi::ix_completion { finished: 0, wake: wake.as_ptr() });
        Ok(Self {
            handle: NonNull::new(handle).expect("ix_stream_create returned a stream"),
            completion: NonNull::from(Box::leak(completion)),
            signals: 0,
            _wake: wake,
        })
    }

    pub fn as_ptr(&self) -> *mut ffi::ix_stream {
        self.handle.as_ptr()
    }

    /// # Safety
    /// Both memory ranges must stay valid until the work in the stream has finished.
    pub unsafe fn copy(&mut self, target: *mut c_void, source: *const c_void, size: usize) -> Result<()> {
        call(|error| unsafe { ffi::ix_stream_copy(self.handle.as_ptr(), target, source, size, error) })
    }

    pub fn record(&mut self, event: &Event) -> Result<()> {
        call(|error| unsafe { ffi::ix_stream_record(self.handle.as_ptr(), event.as_ptr(), error) })
    }

    /// Later work in this stream starts after the last recorded position of the event. Does not block.
    pub fn wait(&mut self, event: &Event) -> Result<()> {
        call(|error| unsafe { ffi::ix_stream_wait(self.handle.as_ptr(), event.as_ptr(), error) })
    }

    /// Marks the end of the work that has been added so far.
    pub fn signal(&mut self) -> Result<()> {
        call(|error| unsafe { ffi::ix_stream_signal(self.handle.as_ptr(), self.completion.as_ptr(), error) })?;
        self.signals = self.signals.wrapping_add(1);
        Ok(())
    }

    /// Returns whether all signals have been reached, or the error of the stream.
    pub fn finished(&mut self) -> Result<bool> {
        let finished = unsafe { AtomicU32::from_ptr(&raw mut (*self.completion.as_ptr()).finished) };
        if finished.load(Ordering::Acquire) == self.signals {
            return Ok(true);
        }
        call(|error| unsafe { ffi::ix_stream_check(self.handle.as_ptr(), error) })?;
        Ok(false)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            ffi::ix_stream_destroy(self.handle.as_ptr());
            drop(Box::from_raw(self.completion.as_ptr()));
        }
    }
}
