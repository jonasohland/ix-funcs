use ix_core::{FlowRequest, OldFlows, OpenFlow};

/// Work with flows that takes too long for the manager, because it registers memory with CUDA.
/// There is one job at a time, so that a closed flow is released before it is opened again.
#[derive(Default)]
pub struct FlowJob {
    pub old: Vec<OldFlows>,
    pub unused: Vec<OpenFlow>,
    pub request: Option<(FlowKey, FlowRequest)>,
}

/// A flow that is being opened for an input of an instance.
pub struct FlowKey {
    pub instance: u64,
    pub input: String,
    pub flow_id: String,
}

/// The result of a `FlowJob` with a request.
pub struct Opened {
    pub key: FlowKey,
    pub result: ix_core::Result<OpenFlow>,
}

impl FlowJob {
    /// Blocks.
    pub fn run(self) -> Option<Opened> {
        self.old.iter().for_each(OldFlows::release);
        self.unused.into_iter().for_each(OpenFlow::release);
        let (key, request) = self.request?;
        Some(Opened { key, result: request.open() })
    }
}
