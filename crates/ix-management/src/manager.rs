//! Compares the desired state with the running instance and applies the difference.

mod assets;
mod connections;
mod desired;

use std::{sync::Arc, time::Instant};

use ix_control::v1::{
    DesiredState, OutputFlow, Result as Applied, TableStatus, TableUpdate, function_message::Message, result::Outcome,
    table_status,
};
use ix_core::{
    AssetError, AssetLoader, Context, Event, FlowRequest, LoadedAsset, MediaFunction, NativeParams, OldFlows, OpenFlow,
    Running, Setup, TableResult, TableRow, mxl::Instance as Mxl,
};
use ix_proto::InvalidField;
use tokio::sync::mpsc;

use self::{
    assets::{Asset, Assets},
    connections::Connections,
    desired::Desired,
};

/// Work with flows that takes too long for the manager, because it registers memory with CUDA.
/// There is one job at a time, so that a closed flow is released before it is opened again.
pub struct FlowJob {
    old: Vec<OldFlows>,
    unused: Vec<OpenFlow>,
    request: Option<(FlowKey, FlowRequest)>,
}

/// A flow that is being opened for an input of an instance.
struct FlowKey {
    instance: u64,
    input: String,
    flow_id: String,
}

/// The result of a `FlowJob` with a request.
pub struct Opened {
    key: FlowKey,
    result: ix_core::Result<OpenFlow>,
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

/// An asset that is being loaded for a slot of an instance.
pub struct AssetKey {
    instance: u64,
    slot: String,
    pub asset: Asset,
}

/// An instance that needs table updates.
pub struct TableUser {
    pub number: u64,
    pub name: String,
    /// The last state that was applied.
    pub revision: u64,
}

struct Active<F: MediaFunction> {
    /// The last state that was applied.
    revision: u64,
    /// Is different for each instance of the process.
    number: u64,
    name: String,
    outputs: Vec<OutputFlow>,
    config: F::Config,
    running: Running<NativeParams<F>>,
    connections: Connections,
    assets: Assets,
}

impl<F: MediaFunction> Active<F> {
    fn matches(&self, desired: &Desired<F>) -> bool {
        self.name == desired.name && self.outputs == desired.outputs && self.config == desired.config
    }

    fn update(&mut self, desired: Desired<F>) -> Result<Vec<Message>, InvalidField> {
        desired.slots.check(&self.running)?;
        self.running.set_schedule(desired.schedule);
        self.revision = desired.revision;
        let mut messages = self.connections.set(&self.running, desired.slots.connections);
        messages.extend(self.assets.set(&mut self.running, desired.slots.assets));
        Ok(messages)
    }
}

enum Failure {
    /// Nothing has changed.
    Rejected(InvalidField),
    Failed(String),
}

impl From<ix_core::Error> for Failure {
    fn from(error: ix_core::Error) -> Self {
        Self::Failed(error.to_string())
    }
}

/// Owns the instance of the process. The functions block.
pub struct Manager<F: MediaFunction> {
    mxl: Arc<Mxl>,
    gpu: Option<i32>,
    events: mpsc::UnboundedSender<Event>,
    active: Option<Active<F>>,
    /// The number of instances that were created.
    count: u64,
    messages: Vec<Message>,
    /// The newest table update that was applied and not reported yet.
    applied: Option<u64>,
    /// The loops have replaced flows.
    has_old_flows: bool,
    /// Flows that were opened, but are not needed anymore.
    unused: Vec<OpenFlow>,
}

impl<F: MediaFunction> Manager<F> {
    pub fn new(mxl: Arc<Mxl>, gpu: Option<i32>, events: mpsc::UnboundedSender<Event>) -> Self {
        Self {
            mxl,
            gpu,
            events,
            active: None,
            count: 0,
            messages: Vec::new(),
            applied: None,
            has_old_flows: false,
            unused: Vec::new(),
        }
    }

    /// The messages for the control plane since the last call.
    pub fn take_messages(&mut self) -> Vec<Message> {
        std::mem::take(&mut self.messages)
    }

    /// The last state that was applied, or 0 without an instance.
    pub fn revision(&self) -> u64 {
        self.active.as_ref().map_or(0, |active| active.revision)
    }

    /// Reports the state of all inputs and assets to a new connection.
    pub fn report_all(&mut self) {
        self.messages.clear();
        self.applied = None;
        if let Some(active) = &mut self.active {
            self.messages.extend(active.connections.messages());
            self.messages.extend(active.assets.messages());
            // The new connection can have the data.
            active.assets.retry_now();
        }
    }

    pub fn apply(&mut self, state: DesiredState) {
        let (outcome, error) = match self.change_instance(state.revision, state.instance) {
            Ok(()) => (Outcome::Applied, String::new()),
            Err(Failure::Rejected(error)) => (Outcome::Rejected, error.to_string()),
            Err(Failure::Failed(error)) => {
                self.stop();
                (Outcome::Failed, error)
            }
        };
        if outcome != Outcome::Applied {
            tracing::warn!("revision {}: {}: {error}", state.revision, outcome.as_str_name());
        }
        self.messages.push(Message::Result(Applied {
            revision: state.revision,
            outcome: outcome.into(),
            error,
            instance: self.active.as_ref().map(|active| active.name.clone()).unwrap_or_default(),
        }));
    }

    fn change_instance(&mut self, revision: u64, instance: Option<ix_control::v1::Instance>) -> Result<(), Failure> {
        let Some(instance) = instance else {
            self.stop();
            return Ok(());
        };
        let desired = Desired::<F>::check(revision, instance).map_err(Failure::Rejected)?;
        if let Some(active) = self.active.as_mut().filter(|active| active.matches(&desired)) {
            self.messages.extend(active.update(desired).map_err(Failure::Rejected)?);
            return Ok(());
        }
        // The new instance can have the same output flows, so the old one ends first.
        self.stop();
        self.create(desired)
    }

    fn create(&mut self, desired: Desired<F>) -> Result<(), Failure> {
        let mut setup = Setup::new(Context {
            mxl: self.mxl.clone(),
            name: desired.name.clone(),
            gpu: self.gpu,
            outputs: desired.outputs.iter().map(|flow| (flow.output.clone(), flow.flow_id.clone())).collect(),
        });
        F::setup(&desired.native, &mut setup)?;
        let events = self.events.clone();
        let mut running = setup.start(desired.schedule, move |event| {
            // This only fails when the process ends.
            let _ = events.send(event);
        })?;
        // The inputs and asset slots are only known now.
        desired.slots.check(&running).map_err(|error| Failure::Failed(error.to_string()))?;
        tracing::info!("created the instance {}", desired.name);
        let (mut connections, mut assets) = (Connections::default(), Assets::default());
        self.messages.extend(connections.set(&running, desired.slots.connections));
        self.messages.extend(assets.set(&mut running, desired.slots.assets));
        self.count += 1;
        self.active = Some(Active {
            revision: desired.revision,
            number: self.count,
            name: desired.name,
            outputs: desired.outputs,
            config: desired.config,
            running,
            connections,
            assets,
        });
        Ok(())
    }

    pub fn stop(&mut self) {
        let Some(active) = self.active.take() else { return };
        self.applied = None;
        let name = active.name;
        match active.running.stop() {
            Ok(loops) => {
                for stats in loops {
                    tracing::info!("stopped the instance {name}: {stats}");
                }
            }
            Err(error) => tracing::error!("the instance {name} has stopped with an error: {error}"),
        }
    }

    pub fn handle(&mut self, event: Event) {
        let Some(active) = &mut self.active else { return };
        let message = match event {
            Event::Connected { input, flow_id } => {
                self.has_old_flows = true;
                active.connections.handle_connected(&input, &flow_id)
            }
            Event::Closed { input, flow_id } => {
                self.has_old_flows = true;
                active.connections.handle_closed(&input, &flow_id)
            }
            Event::Disconnected { .. } => {
                self.has_old_flows = true;
                None
            }
            Event::Asset { slot, version } => {
                active.running.collect_assets();
                active.assets.handle_active(&slot, version)
            }
            Event::Failed { .. } => None,
        };
        self.messages.extend(message);
    }

    /// The time at which `next_flow_job` has something to do. Is empty if there is nothing.
    pub fn next_flow_job_time(&self) -> Option<Instant> {
        if self.has_old_flows || !self.unused.is_empty() {
            return Some(Instant::now());
        }
        self.active.as_ref()?.connections.next_attempt()
    }

    /// Must only be called if no job is running.
    pub fn next_flow_job(&mut self) -> FlowJob {
        let mut job = FlowJob { old: Vec::new(), unused: std::mem::take(&mut self.unused), request: None };
        let has_old_flows = std::mem::take(&mut self.has_old_flows);
        let Some(active) = &mut self.active else { return job };
        if has_old_flows {
            job.old = active.running.old_flows();
        }
        if let Some((input, flow_id)) = active.connections.start_attempt() {
            match active.running.request(&input, &flow_id) {
                Ok(request) => job.request = Some((FlowKey { instance: active.number, input, flow_id }, request)),
                Err(error) => tracing::error!("cannot open a flow for the input {input}: {error}"),
            }
        }
        job
    }

    /// Passes the flow to the loop if it is still needed.
    pub fn handle_opened(&mut self, opened: Opened) {
        let Opened { key: FlowKey { instance, input, flow_id }, result } = opened;
        let active = self.active.as_mut().filter(|active| active.number == instance);
        let Some(active) = active.filter(|active| active.connections.needs(&input, &flow_id)) else {
            self.unused.extend(result.ok());
            return;
        };
        let result = result.and_then(|flow| active.running.pass(&input, flow));
        self.messages.extend(active.connections.handle_attempt(&input, result));
    }

    /// The time at which `next_asset` has something to do. Is empty if there is nothing.
    pub fn next_asset_time(&self) -> Option<Instant> {
        self.active.as_ref()?.assets.next_attempt()
    }

    /// Returns the next asset that must be loaded. `handle_loaded` must be called when its transfer has
    /// ended.
    pub fn next_asset(&mut self) -> Option<(AssetKey, AssetLoader)> {
        let active = self.active.as_mut()?;
        let (slot, asset) = active.assets.start_transfer()?;
        match asset.loader(&active.running, &slot) {
            Ok(loader) => Some((AssetKey { instance: active.number, slot, asset }, loader)),
            Err(error) => {
                active.assets.end_transfer(&slot);
                tracing::error!("cannot load the asset {slot}: {error}");
                None
            }
        }
    }

    /// Whether the asset is still needed. It is also needed if the slot has another desired asset,
    /// because frequent changes could otherwise prevent any asset from becoming active.
    pub fn needs_asset(&self, key: &AssetKey) -> bool {
        self.active.as_ref().is_some_and(|active| active.number == key.instance && active.assets.needs_any(&key.slot))
    }

    /// Passes a loaded asset to its loop if it is still needed. The result is empty if the transfer was
    /// cancelled.
    pub fn handle_loaded(&mut self, key: AssetKey, result: Option<Result<LoadedAsset, AssetError>>) {
        let is_needed = self.needs_asset(&key);
        let AssetKey { instance, slot, asset } = key;
        let Some(active) = self.active.as_mut().filter(|active| active.number == instance) else { return };
        active.assets.end_transfer(&slot);
        let Some(result) = result.filter(|_| is_needed) else { return };
        let result = result.and_then(|loaded| {
            active.running.pass_asset(&slot, loaded).map_err(|error| AssetError::Failed(error.to_string()))
        });
        self.messages.extend(active.assets.handle_attempt(slot, asset, result));
    }

    pub fn table_user(&self) -> Option<TableUser> {
        self.active.as_ref().filter(|active| active.running.has_tables()).map(|active| TableUser {
            number: active.number,
            name: active.name.clone(),
            revision: active.revision,
        })
    }

    pub fn update_tables(&mut self, update: &TableUpdate) {
        let Some(active) = self.active.as_mut() else { return };
        let rows: Vec<TableRow> =
            update.rows.iter().map(|row| TableRow { table: &row.table, index: row.index, value: &row.value }).collect();
        let new =
            ix_core::TableUpdate { version: update.version, time: update.time, snapshot: update.snapshot, rows: &rows };
        match active.running.update_tables(new) {
            Ok(TableResult::Applied) => self.applied = Some(update.version),
            Ok(TableResult::Ignored) => {}
            Err(error) => {
                // The versions in the messages are in ascending order.
                self.report_tables();
                tracing::warn!("table update {}: {error}", update.version);
                self.push_table_status(update.version, table_status::State::Rejected, error.to_string());
            }
        }
    }

    pub fn has_old_tables(&self) -> bool {
        self.active.as_ref().is_some_and(|active| active.running.has_old_tables())
    }

    pub fn collect_tables(&mut self) {
        if let Some(active) = &mut self.active {
            active.running.collect_tables();
        }
    }

    pub fn has_table_status(&self) -> bool {
        self.applied.is_some()
    }

    pub fn report_tables(&mut self) {
        if let Some(version) = self.applied.take() {
            self.push_table_status(version, table_status::State::Applied, String::new());
        }
    }

    fn push_table_status(&mut self, version: u64, state: table_status::State, error: String) {
        self.messages.push(Message::Tables(TableStatus { version, state: state.into(), error }));
    }
}
