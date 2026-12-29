use std::{
    ffi::CStr,
    ptr::{NonNull, null_mut},
};

use crate::{Error, Result, call, ffi};

/// A processor that is implemented in C++.
pub struct Processor {
    kind: &'static ffi::ix_processor_type,
    handle: NonNull<ffi::ix_processor>,
}

unsafe impl Send for Processor {}

impl Processor {
    /// `Config`, `Params` and `Values` are the C structs of the processor, or `()`.
    ///
    /// # Safety
    /// The functions in `kind` must follow the rules of the C API, and the structs must be
    /// the ones that the processor uses.
    pub unsafe fn new<Config, Params, Values>(
        kind: &'static ffi::ix_processor_type,
        config: &Config,
        gpu: i32,
    ) -> Result<Self> {
        check_sizes::<Config, Params, Values>(kind)?;
        let create = kind.create.expect("create is set");
        let mut handle = null_mut();
        call(|error| unsafe { create((config as *const Config).cast(), gpu, &mut handle, error) })?;
        Ok(Self { kind, handle: NonNull::new(handle).expect("create returned a processor") })
    }

    pub fn inputs(&self) -> &'static [ffi::ix_slot] {
        unsafe { slots(self.kind.inputs, self.kind.input_count) }
    }

    pub fn outputs(&self) -> &'static [ffi::ix_slot] {
        unsafe { slots(self.kind.outputs, self.kind.output_count) }
    }

    pub fn tables(&self) -> &'static [ffi::ix_table_slot] {
        unsafe { slots(self.kind.tables, self.kind.table_count) }
    }

    pub fn assets(&self) -> &'static [ffi::ix_asset_slot] {
        unsafe { slots(self.kind.assets, self.kind.asset_count) }
    }

    /// # Safety
    /// All pointers in `info` must be valid as described in the C API. The media memory must
    /// stay valid until the work in the stream has finished.
    pub unsafe fn process(&mut self, info: &ffi::ix_process_info) -> Result<()> {
        let process = self.kind.process.expect("process is set");
        call(|error| unsafe { process(self.handle.as_ptr(), info, error) })
    }

    /// Must be called after the work of the last call of `process` has finished.
    pub fn finish(&mut self) -> Result<()> {
        match self.kind.finish {
            Some(finish) => call(|error| unsafe { finish(self.handle.as_ptr(), error) }),
            None => Ok(()),
        }
    }
}

impl Drop for Processor {
    fn drop(&mut self) {
        let destroy = self.kind.destroy.expect("destroy is set");
        unsafe { destroy(self.handle.as_ptr()) }
    }
}

fn check_sizes<Config, Params, Values>(kind: &ffi::ix_processor_type) -> Result<()> {
    for (what, native, rust) in [
        ("config", kind.config_size, size_of::<Config>()),
        ("params", kind.params_size, size_of::<Params>()),
        ("values", kind.values_size, size_of::<Values>()),
    ] {
        if native != rust {
            let processor = unsafe { CStr::from_ptr(kind.name) }.to_string_lossy().into_owned();
            return Err(Error::Size { processor, what, native, rust });
        }
    }
    Ok(())
}

unsafe fn slots<T>(first: *const T, count: usize) -> &'static [T] {
    // The pointer can be null if there are no slots.
    if count == 0 { &[] } else { unsafe { std::slice::from_raw_parts(first, count) } }
}
