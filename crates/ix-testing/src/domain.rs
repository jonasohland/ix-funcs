use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use ix_core::{
    Result,
    audio::{self, AudioSink, AudioSource},
    mxl::Instance,
    sink::FlowSink,
    source::FlowSource,
};

use crate::flow::definition;

/// A temporary domain. Dropping it removes the directory.
pub struct Domain {
    path: PathBuf,
    pub mxl: Arc<Instance>,
}

impl Domain {
    pub fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = PathBuf::from(format!("/dev/shm/ix-testing-{}-{count}", std::process::id()));
        std::fs::create_dir_all(&path).expect("the domain can be created");
        let mxl = Instance::open(&path).expect("MXL can open the domain");
        Self { path, mxl }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Creates a flow with the format of `format`. Dropping the sink removes the flow.
    pub fn create_flow(&self, id: &str) -> FlowSink {
        self.create_flow_with_rate(id, 50)
    }

    pub fn create_flow_with_rate(&self, id: &str, rate: u32) -> FlowSink {
        FlowSink::create(self.mxl.clone(), &definition(id, rate)).expect("the flow can be created")
    }

    /// Waits until the flow exists.
    pub fn open_flow(&self, id: &str) -> FlowSource {
        retry(|| FlowSource::open(self.mxl.clone(), id))
    }

    /// Creates a flow with samples. Dropping the sink removes the flow.
    pub fn create_audio_flow(&self, id: &str, channel_count: u32, block_size: u32) -> AudioSink {
        let definition = audio::to_definition(channel_count, id, "test", "Audio");
        AudioSink::create(self.mxl.clone(), &definition, block_size).expect("the flow can be created")
    }

    /// Waits until the flow exists.
    pub fn open_audio_flow(&self, id: &str, block_size: u32) -> AudioSource {
        retry(|| AudioSource::open(self.mxl.clone(), id, block_size))
    }
}

fn retry<T>(open: impl Fn() -> Result<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match open() {
            Ok(source) => return source,
            Err(error) if Instant::now() > deadline => panic!("cannot open the flow: {error}"),
            Err(_) => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}

impl Default for Domain {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Domain {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
