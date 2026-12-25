//! Compares the desired state with the running instance and applies the difference.

use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

use ix_control::v1::{
    AssetStatus, Connection, DesiredState, FunctionMessage, InputStatus, Instance, OutputFlow, Result as Applied,
    TableStatus, TableUpdate, asset_status, function_message::Message as Outgoing, input_status::State,
    result::Outcome, table_status,
};
use ix_core::{
    AssetError, AssetLoader, Context, Event, FlowRequest, LoadedAsset, MediaFunction, NativeParams, OldFlows, OpenFlow,
    Running, Schedule, Setup, TableResult, TableRow, mxl::Instance as Mxl,
};
use ix_proto::{InvalidField, ToNative};
use prost::Name;
use prost_types::Any;
use tokio::sync::mpsc;

use crate::client::{FIRST_DELAY, MAX_DELAY};

/// The time between two attempts to open a flow.
const RETRY: Duration = Duration::from_millis(100);

/// A desired connection of an input.
struct Link {
    flow_id: String,
    state: State,
    error: String,
    /// The flow is open and belongs to the loop.
    open: bool,
    /// The time of the next attempt to open the flow.
    next_attempt: Instant,
}

/// Work with flows that takes too long for the manager, because it registers memory with CUDA.
/// There is one job at a time, so that a closed flow is released before it is opened again.
pub struct FlowJob {
    old: Vec<OldFlows>,
    unused: Vec<OpenFlow>,
    /// The number of the instance, the input, the flow ID and the request.
    request: Option<(u64, String, String, FlowRequest)>,
}

/// The result of a `FlowJob` with a request.
pub struct Opened {
    instance: u64,
    input: String,
    flow_id: String,
    result: ix_core::Result<OpenFlow>,
}

impl FlowJob {
    /// Blocks.
    pub fn run(self) -> Option<Opened> {
        self.old.iter().for_each(OldFlows::release);
        self.unused.into_iter().for_each(OpenFlow::release);
        let (instance, input, flow_id, request) = self.request?;
        Some(Opened { instance, input, flow_id, result: request.open() })
    }
}

/// Identifies the data and its description.
#[derive(Clone, PartialEq)]
pub struct Asset {
    pub sha256: [u8; 32],
    size: u64,
    info: Option<Any>,
}

/// An asset that is being loaded for a slot of an instance.
#[derive(Clone)]
pub struct AssetKey {
    instance: u64,
    slot: String,
    pub asset: Asset,
}

/// The desired asset of a slot.
struct DesiredAsset {
    asset: Asset,
    state: asset_status::State,
    error: String,
    /// Is empty if the data is being loaded or is not needed.
    next_attempt: Option<Instant>,
    /// The time between the next failure and the attempt after it.
    delay: Duration,
}

/// The last asset that was passed to the loop.
struct PassedAsset {
    asset: Asset,
    version: u64,
    active: bool,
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
    links: BTreeMap<String, Link>,
    /// The key is the slot.
    assets: BTreeMap<String, DesiredAsset>,
    /// The key is the slot.
    passed: BTreeMap<String, PassedAsset>,
}

/// An instance that needs table updates.
pub struct TableUser {
    pub number: u64,
    pub name: String,
    /// The last state that was applied.
    pub revision: u64,
}

/// A state that has been checked.
struct Desired<F: MediaFunction> {
    revision: u64,
    name: String,
    outputs: Vec<OutputFlow>,
    config: F::Config,
    native: <F::Config as ToNative>::Native,
    connections: Vec<Connection>,
    schedule: Schedule<NativeParams<F>>,
    /// With their slots.
    assets: Vec<(String, Asset)>,
}

/// Owns the instance of the process. The functions block.
pub struct Manager<F: MediaFunction> {
    mxl: Arc<Mxl>,
    gpu: Option<i32>,
    events: mpsc::Sender<Event>,
    active: Option<Active<F>>,
    /// The number of instances that were created.
    count: u64,
    messages: Vec<FunctionMessage>,
    /// The newest table update that was applied and not reported yet.
    applied: Option<u64>,
    /// The loops have replaced flows.
    has_old_flows: bool,
    /// Flows that were opened, but are not needed anymore.
    unused: Vec<OpenFlow>,
}

impl<F: MediaFunction> Manager<F> {
    pub fn new(mxl: Arc<Mxl>, gpu: Option<i32>, events: mpsc::Sender<Event>) -> Self {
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
    pub fn take_messages(&mut self) -> Vec<FunctionMessage> {
        std::mem::take(&mut self.messages)
    }

    /// The last state that was applied, or 0 without an instance.
    pub fn revision(&self) -> u64 {
        self.active.as_ref().map_or(0, |active| active.revision)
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
                let state = table_status::State::Rejected;
                self.messages.push(table_status(update.version, state, error.to_string()));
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
            self.messages.push(table_status(version, table_status::State::Applied, String::new()));
        }
    }

    /// The time at which `next_job` has something to do. Is empty if there is nothing.
    pub fn next_job_time(&self) -> Option<Instant> {
        if self.has_old_flows || !self.unused.is_empty() {
            return Some(Instant::now());
        }
        let links = self.active.iter().flat_map(|active| active.links.values());
        links.filter(|link| !link.open).map(|link| link.next_attempt).min()
    }

    /// Must only be called if no job is running.
    pub fn next_job(&mut self) -> FlowJob {
        let mut job = FlowJob { old: Vec::new(), unused: std::mem::take(&mut self.unused), request: None };
        let has_old_flows = std::mem::take(&mut self.has_old_flows);
        let Some(active) = &mut self.active else { return job };
        if has_old_flows {
            job.old = active.running.old_flows();
        }
        // The flow that has waited for the longest time, so that a missing one does not delay others.
        let now = Instant::now();
        let waiting = active.links.iter_mut().filter(|(_, link)| !link.open && link.next_attempt <= now);
        if let Some((input, link)) = waiting.min_by_key(|(_, link)| link.next_attempt) {
            link.next_attempt = now + RETRY;
            match active.running.request(input, &link.flow_id) {
                Ok(request) => job.request = Some((active.number, input.clone(), link.flow_id.clone(), request)),
                Err(error) => tracing::error!("cannot open a flow for the input {input}: {error}"),
            }
        }
        job
    }

    /// Passes the flow to the loop if it is still needed.
    pub fn handle_opened(&mut self, opened: Opened) {
        let Opened { instance, input, flow_id, result } = opened;
        let active = self.active.as_mut().filter(|active| active.number == instance);
        let link = active.and_then(|active| {
            let link = active.links.get_mut(&input).filter(|link| !link.open && link.flow_id == flow_id)?;
            Some((&active.running, link))
        });
        let Some((running, link)) = link else {
            self.unused.extend(result.ok());
            return;
        };
        let (state, error) = match result.and_then(|flow| running.pass(&input, flow)) {
            Ok(()) => {
                // The loop reports when it uses the flow.
                link.open = true;
                return;
            }
            Err(error @ ix_core::Error::Format(_)) => (State::NotAccepted, error.to_string()),
            Err(error) => (State::Opening, error.to_string()),
        };
        link.next_attempt = Instant::now() + RETRY;
        if (link.state, &link.error) != (state, &error) {
            tracing::info!("cannot open the flow {flow_id} for the input {input}: {error}");
            link.state = state;
            link.error = error;
            self.messages.push(status(&input, link));
        }
    }

    pub fn apply(&mut self, state: DesiredState) {
        let (outcome, error) = match state.instance.map(|instance| check::<F>(state.revision, instance)).transpose() {
            Err(error) => (Outcome::Rejected, error.to_string()),
            Ok(None) => {
                self.stop();
                (Outcome::Applied, String::new())
            }
            Ok(Some(desired)) => match self.update(desired) {
                Ok(()) => (Outcome::Applied, String::new()),
                Err(Failure::Rejected(error)) => (Outcome::Rejected, error.to_string()),
                Err(Failure::Failed(error)) => {
                    self.stop();
                    (Outcome::Failed, error)
                }
            },
        };
        if outcome != Outcome::Applied {
            tracing::warn!("revision {}: {}: {error}", state.revision, outcome.as_str_name());
        }
        let result = Applied {
            revision: state.revision,
            outcome: outcome.into(),
            error,
            instance: self.active.as_ref().map(|active| active.name.clone()).unwrap_or_default(),
        };
        self.messages.push(FunctionMessage { message: Some(Outgoing::Result(result)) });
    }

    fn update(&mut self, desired: Desired<F>) -> Result<(), Failure> {
        let unchanged = self.active.as_ref().is_some_and(|active| {
            active.name == desired.name && active.outputs == desired.outputs && active.config == desired.config
        });
        let (connections, assets) = (desired.connections, desired.assets);
        if unchanged {
            let active = self.active.as_mut().expect("the instance is active");
            check_inputs(&active.running, &connections).map_err(Failure::Rejected)?;
            check_assets(&active.running, &assets).map_err(Failure::Rejected)?;
            active.running.set_schedule(desired.schedule);
            active.revision = desired.revision;
        } else {
            // The new instance can have the same output flows, so the old one ends first.
            self.stop();
            let failed = |error: ix_core::Error| Failure::Failed(error.to_string());
            let mut setup = Setup::new(Context {
                mxl: self.mxl.clone(),
                name: desired.name.clone(),
                gpu: self.gpu,
                outputs: desired.outputs.iter().map(|flow| (flow.output.clone(), flow.flow_id.clone())).collect(),
            });
            F::setup(&desired.native, &mut setup).map_err(failed)?;
            let events = self.events.clone();
            let running = setup
                .start(desired.schedule, move |event| {
                    if events.try_send(event).is_err() {
                        tracing::warn!("an event is lost, because the queue is full");
                    }
                })
                .map_err(failed)?;
            // The inputs and asset slots are only known now.
            check_inputs(&running, &connections)
                .and_then(|()| check_assets(&running, &assets))
                .map_err(|error| Failure::Failed(error.to_string()))?;
            tracing::info!("created the instance {}", desired.name);
            self.count += 1;
            self.active = Some(Active {
                revision: desired.revision,
                number: self.count,
                name: desired.name,
                outputs: desired.outputs,
                config: desired.config,
                running,
                links: BTreeMap::new(),
                assets: BTreeMap::new(),
                passed: BTreeMap::new(),
            });
        }
        self.set_connections(connections);
        self.set_assets(assets);
        Ok(())
    }

    /// Changes the desired connections. An input keeps its flow until the new one is open.
    fn set_connections(&mut self, connections: Vec<Connection>) {
        let Some(active) = &mut self.active else { return };
        let mut old = std::mem::take(&mut active.links);
        for Connection { input, flow_id } in connections {
            let link = match old.remove(&input) {
                Some(link) if link.flow_id == flow_id => link,
                _ => {
                    let link = Link {
                        flow_id,
                        state: State::Opening,
                        error: String::new(),
                        open: false,
                        next_attempt: Instant::now(),
                    };
                    self.messages.push(status(&input, &link));
                    link
                }
            };
            active.links.insert(input, link);
        }
        for input in old.keys() {
            if let Err(error) = active.running.disconnect(input) {
                tracing::error!("cannot disconnect the input {input}: {error}");
            }
        }
    }

    /// Changes the desired assets. A slot keeps its asset until the new one is loaded.
    fn set_assets(&mut self, assets: Vec<(String, Asset)>) {
        let Some(active) = &mut self.active else { return };
        let mut old = std::mem::take(&mut active.assets);
        for (slot, asset) in assets {
            let desired = match old.remove(&slot) {
                Some(desired) if desired.asset == asset => desired,
                _ => {
                    let passed = active.passed.get(&slot).filter(|passed| passed.asset == asset);
                    let desired = DesiredAsset {
                        asset,
                        state: match passed {
                            Some(PassedAsset { active: true, .. }) => asset_status::State::Active,
                            _ => asset_status::State::Loading,
                        },
                        error: String::new(),
                        next_attempt: passed.is_none().then(Instant::now),
                        delay: FIRST_DELAY,
                    };
                    self.messages.push(asset_status(&slot, &desired));
                    desired
                }
            };
            active.assets.insert(slot, desired);
        }
        for slot in old.keys() {
            if active.passed.remove(slot).is_some()
                && let Err(error) = active.running.unload(slot)
            {
                tracing::error!("cannot remove the asset {slot}: {error}");
            }
        }
    }

    /// The time at which `next_asset` has something to do. Is empty if there is nothing.
    pub fn next_asset_time(&self) -> Option<Instant> {
        self.active.iter().flat_map(|active| active.assets.values()).filter_map(|desired| desired.next_attempt).min()
    }

    /// Returns the next asset that must be loaded. Must only be called if no other one is being loaded.
    pub fn next_asset(&mut self) -> Option<(AssetKey, AssetLoader)> {
        let active = self.active.as_mut()?;
        // The asset that has waited for the longest time, so that a missing one does not delay others.
        let waiting = active.assets.iter_mut().filter(|(_, desired)| desired.next_attempt.is_some());
        let (slot, desired) = waiting.min_by_key(|(_, desired)| desired.next_attempt)?;
        desired.next_attempt = None;
        let asset = desired.asset.clone();
        match active.running.load(slot, asset.sha256, asset.size, asset.info.as_ref()) {
            Ok(loader) => Some((AssetKey { instance: active.number, slot: slot.clone(), asset }, loader)),
            Err(error) => {
                tracing::error!("cannot load the asset {slot}: {error}");
                None
            }
        }
    }

    /// Whether the asset is still needed. It is also needed if the slot has another desired asset,
    /// because frequent changes could otherwise prevent any asset from becoming active.
    pub fn needs_asset(&self, key: &AssetKey) -> bool {
        let Some(active) = self.active.as_ref().filter(|active| active.number == key.instance) else { return false };
        let passed = active.passed.get(&key.slot).map(|passed| &passed.asset);
        active.assets.get(&key.slot).is_some_and(|desired| passed != Some(&desired.asset))
    }

    /// Passes a loaded asset to its loop if it is still needed.
    pub fn handle_asset(&mut self, key: AssetKey, result: Result<LoadedAsset, AssetError>) {
        if !self.needs_asset(&key) {
            return;
        }
        let Some(active) = &mut self.active else { return };
        let AssetKey { slot, asset, .. } = key;
        let desired = active.assets.get_mut(&slot).filter(|desired| desired.asset == asset);
        let result = result.and_then(|loaded| {
            active.running.pass_asset(&slot, loaded).map_err(|error| AssetError::Failed(error.to_string()))
        });
        let error = match result {
            Ok(version) => {
                // The loop reports when it uses the asset.
                active.passed.insert(slot, PassedAsset { asset, version, active: false });
                if let Some(desired) = desired {
                    desired.next_attempt = None;
                }
                return;
            }
            Err(error) => error,
        };
        let Some(desired) = desired else { return };
        let state = match error {
            AssetError::Rejected(_) => {
                desired.next_attempt = None;
                asset_status::State::Rejected
            }
            AssetError::Failed(_) => {
                desired.next_attempt = Some(Instant::now() + desired.delay);
                desired.delay = (desired.delay * 2).min(MAX_DELAY);
                asset_status::State::Failed
            }
        };
        let error = error.to_string();
        if (desired.state, &desired.error) != (state, &error) {
            tracing::warn!("cannot load the asset {slot}: {error}");
            desired.state = state;
            desired.error = error;
            self.messages.push(asset_status(&slot, desired));
        }
    }

    fn handle_active_asset(&mut self, slot: &str, version: u64) {
        let Some(active) = &mut self.active else { return };
        active.running.collect_assets();
        let Some(passed) = active.passed.get_mut(slot).filter(|passed| passed.version == version) else { return };
        passed.active = true;
        tracing::info!("the asset {slot} is active");
        if let Some(desired) = active.assets.get_mut(slot).filter(|desired| desired.asset == passed.asset) {
            desired.state = asset_status::State::Active;
            desired.error.clear();
            self.messages.push(asset_status(slot, desired));
        }
    }

    pub fn handle(&mut self, event: Event) {
        if let Event::Asset { slot, version } = &event {
            return self.handle_active_asset(slot, *version);
        }
        let Some(active) = &mut self.active else { return };
        let (input, flow_id, state) = match &event {
            Event::Connected { input, flow_id } => (input, flow_id, State::Connected),
            Event::Closed { input, flow_id } => (input, flow_id, State::Opening),
            Event::Disconnected { .. } => {
                self.has_old_flows = true;
                return;
            }
            Event::Asset { .. } | Event::Failed { .. } => return,
        };
        self.has_old_flows = true;
        // An event can be older than the last change of the connection.
        let Some(link) = active.links.get_mut(input).filter(|link| link.open && link.flow_id == *flow_id) else {
            return;
        };
        match state {
            State::Connected => tracing::info!("the input {input} is connected to the flow {flow_id}"),
            _ => tracing::info!("the flow {flow_id} of the input {input} is closed"),
        }
        link.open = state == State::Connected;
        link.next_attempt = Instant::now();
        link.state = state;
        link.error.clear();
        self.messages.push(status(input, link));
    }

    /// Reports the state of all inputs and assets to a new connection.
    pub fn report_all(&mut self) {
        self.messages.clear();
        self.applied = None;
        if let Some(active) = &mut self.active {
            self.messages.extend(active.links.iter().map(|(input, link)| status(input, link)));
            for (slot, desired) in &mut active.assets {
                self.messages.push(asset_status(slot, desired));
                // The new connection can have the data.
                desired.next_attempt = desired.next_attempt.map(|_| Instant::now());
                desired.delay = FIRST_DELAY;
            }
        }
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
}

enum Failure {
    /// Nothing has changed.
    Rejected(InvalidField),
    Failed(String),
}

fn status(input: &str, link: &Link) -> FunctionMessage {
    FunctionMessage {
        message: Some(Outgoing::Input(InputStatus {
            input: input.into(),
            flow_id: link.flow_id.clone(),
            state: link.state.into(),
            error: link.error.clone(),
        })),
    }
}

fn table_status(version: u64, state: table_status::State, error: String) -> FunctionMessage {
    FunctionMessage { message: Some(Outgoing::Tables(TableStatus { version, state: state.into(), error })) }
}

fn asset_status(slot: &str, desired: &DesiredAsset) -> FunctionMessage {
    FunctionMessage {
        message: Some(Outgoing::Asset(AssetStatus {
            slot: slot.into(),
            sha256: desired.asset.sha256.into(),
            state: desired.state.into(),
            error: desired.error.clone(),
        })),
    }
}

fn check_assets<Params: Clone + Send + 'static>(
    running: &Running<Params>,
    assets: &[(String, Asset)],
) -> Result<(), InvalidField> {
    for (index, (slot, asset)) in assets.iter().enumerate() {
        let loader = running.load(slot, asset.sha256, asset.size, asset.info.as_ref());
        loader.map_err(|error| error.within(&format!("assets[{index}]")))?;
    }
    Ok(())
}

fn check_inputs<Params: Clone + Send + 'static>(
    running: &Running<Params>,
    connections: &[Connection],
) -> Result<(), InvalidField> {
    for (index, connection) in connections.iter().enumerate() {
        if !running.inputs().any(|input| input == connection.input) {
            let reason = format!("the function has no input {}", connection.input);
            return Err(InvalidField::new(format!("connections[{index}].input"), reason));
        }
    }
    Ok(())
}

/// Checks everything that does not need the instance.
fn check<F: MediaFunction>(revision: u64, mut instance: Instance) -> Result<Desired<F>, InvalidField> {
    if instance.name.is_empty() {
        return Err(InvalidField::missing("name"));
    }
    let outputs: Vec<&str> = instance.outputs.iter().map(|flow| flow.output.as_str()).collect();
    check_unique("outputs", "output", &outputs)?;
    let flow_ids: Vec<&str> = instance.outputs.iter().map(|flow| flow.flow_id.as_str()).collect();
    check_unique("outputs", "flow_id", &flow_ids)?;
    let inputs: Vec<&str> = instance.connections.iter().map(|connection| connection.input.as_str()).collect();
    check_unique("connections", "input", &inputs)?;

    let slots: Vec<&str> = instance.assets.iter().map(|asset| asset.slot.as_str()).collect();
    check_unique("assets", "slot", &slots)?;
    let mut assets = Vec::with_capacity(instance.assets.len());
    for (index, asset) in instance.assets.into_iter().enumerate() {
        let sha256 = asset.sha256.try_into().map_err(|wrong: Vec<u8>| {
            InvalidField::new(format!("assets[{index}].sha256"), format!("has {} bytes instead of 32", wrong.len()))
        })?;
        if asset.size == 0 {
            return Err(InvalidField::new(format!("assets[{index}].size"), "is 0"));
        }
        assets.push((asset.slot, Asset { sha256, size: asset.size, info: asset.info }));
    }

    // The order has no meaning, so another order must not create a new instance.
    instance.outputs.sort_by(|a, b| a.output.cmp(&b.output));

    let (config, native) = decode::<F::Config>(instance.config.as_ref(), "config")?;
    F::check(&native).map_err(|error| error.within("config"))?;
    let mut sets = Vec::with_capacity(instance.schedule.len());
    for (index, entry) in instance.schedule.iter().enumerate() {
        let path = format!("schedule[{index}].params");
        let (_, params) = decode::<F::Params>(entry.params.as_ref(), &path)?;
        F::check_params(&native, &params).map_err(|error| error.within(&path))?;
        sets.push((entry.time, params));
    }
    let schedule = Schedule::new(sets).map_err(|error| InvalidField::new("schedule", error.to_string()))?;
    Ok(Desired {
        revision,
        name: instance.name,
        outputs: instance.outputs,
        config,
        native,
        connections: instance.connections,
        schedule,
        assets,
    })
}

fn check_unique(list: &str, field: &str, values: &[&str]) -> Result<(), InvalidField> {
    for (index, value) in values.iter().enumerate() {
        let path = || format!("{list}[{index}].{field}");
        if value.is_empty() {
            return Err(InvalidField::missing(&path()));
        }
        if values[..index].contains(value) {
            return Err(InvalidField::new(path(), format!("{value} is used twice")));
        }
    }
    Ok(())
}

fn decode<M: Name + Default + ToNative>(any: Option<&Any>, path: &str) -> Result<(M, M::Native), InvalidField> {
    let any = any.ok_or_else(|| InvalidField::missing(path))?;
    let message: M = any.to_msg().map_err(|error| InvalidField::new(path, error.to_string()))?;
    let native = message.to_native().map_err(|error| error.within(path))?;
    Ok((message, native))
}

#[cfg(test)]
mod tests {
    use ix_control::v1::ScheduledParams;
    use ix_testing::{Invert, format, proto};

    use super::*;

    #[test]
    fn the_order_of_the_outputs_has_no_meaning() {
        let outputs = |names: [&str; 2]| {
            let flow = |name: &str| OutputFlow { output: name.into(), flow_id: format!("flow-{name}") };
            let instance = Instance {
                name: "test".into(),
                outputs: names.map(flow).into(),
                config: Some(Any::from_msg(&proto::Config { format: Some(format()) }).unwrap()),
                connections: Vec::new(),
                schedule: vec![ScheduledParams {
                    time: 0,
                    params: Some(Any::from_msg(&proto::Params::default()).unwrap()),
                }],
                assets: Vec::new(),
            };
            check::<Invert>(1, instance).map(|desired| desired.outputs).unwrap()
        };
        assert_eq!(outputs(["fill", "key"]), outputs(["key", "fill"]));
    }
}
