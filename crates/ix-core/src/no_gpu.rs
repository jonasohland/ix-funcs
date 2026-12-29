//! Replaces `gpu.rs` if the feature is off. The types have no values.

use std::{
    convert::Infallible,
    ffi::c_void,
    path::Path,
    sync::{Arc, atomic::AtomicU32},
};

use crate::{Error, Grain, Result};

fn unsupported<T>() -> Result<T> {
    Err(Error::Unsupported("ix-core was built without the feature gpu".into()))
}

pub struct Stream(Infallible);

impl Stream {
    pub(crate) fn new(_: i32, _: Arc<AtomicU32>) -> Result<Self> {
        unsupported()
    }

    pub(crate) unsafe fn copy(&mut self, _: *mut c_void, _: *const c_void, _: usize) -> Result<()> {
        match self.0 {}
    }

    pub(crate) fn signal(&mut self) -> Result<()> {
        match self.0 {}
    }

    pub(crate) fn finished(&mut self) -> Result<bool> {
        match self.0 {}
    }
}

pub(crate) struct Memory(Infallible);

impl Memory {
    pub fn new(_: i32, _: usize) -> Result<Self> {
        unsupported()
    }

    pub fn registered(_: i32, _: usize) -> Result<Self> {
        unsupported()
    }

    pub fn address(&self) -> *mut c_void {
        match self.0 {}
    }
}

pub(crate) struct UploadTarget(Infallible);

impl UploadTarget {
    pub fn new(_: i32, _: usize) -> Result<Self> {
        unsupported()
    }

    pub fn address(&self) -> *mut c_void {
        match self.0 {}
    }

    pub fn ready(&self) -> *mut c_void {
        match self.0 {}
    }
}

pub(crate) struct Uploads(Infallible);

impl Uploads {
    pub fn new(_: i32, _: Arc<AtomicU32>) -> Result<Self> {
        unsupported()
    }

    pub unsafe fn copy(&mut self, _: &UploadTarget, _: *const c_void, _: usize) -> Result<()> {
        match self.0 {}
    }

    pub fn finish_before(&mut self, _: &mut Stream) -> Result<()> {
        match self.0 {}
    }
}

pub(crate) struct RegisteredGrains(Infallible);

impl RegisteredGrains {
    pub fn new(_: i32, _: &Path, _: usize, _: usize) -> Result<Self> {
        unsupported()
    }

    pub fn release(self) {
        match self.0 {}
    }

    pub fn payload(&self, _: &Grain) -> *mut u8 {
        match self.0 {}
    }
}
