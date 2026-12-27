//! The threads of an instance.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

use ix_proto::InvalidField;

use crate::{
    AssetLoader, AssetSpec, Error, LoadedAsset, Need, Result, TableUpdate,
    assets::AssetSender,
    exchange::Object,
    input::{Connector, FlowRequest, OldFlows, OpenFlow},
    mxl::Instance,
    schedule::{Schedule, ScheduleLink},
    setup::LoopParts,
    stats::Stats,
    tables::{Master, TableResult},
    wait::ThreadCounter,
    work::{Run, run_until},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The loop uses the last connection of this input. `Running::old_flows` has the one before.
    Connected { input: String, flow_id: String },
    /// The flow has been removed or replaced. `Running::connect` opens it again.
    Closed { input: String, flow_id: String },
    /// The input has no flow after `Running::disconnect`. `Running::old_flows` has the last one.
    Disconnected { input: String },
    /// An `adaptive` loop does not wait for this input anymore, because its grains are not there within the
    /// deadline offset. The flow can also have stopped.
    Late { input: String },
    /// An `adaptive` loop waits for this input again.
    OnTime { input: String },
    /// The loop uses the last asset that was passed to the slot, or the slot is empty after
    /// `Running::unload`. The version is the one that these functions have returned.
    Asset { slot: String, version: u64 },
    /// A loop has ended because of an error, and `Running::stop` returns it.
    Failed { message: String },
}

pub(crate) type Events = Arc<dyn Fn(Event) + Send + Sync>;

struct RunningLoop<Params> {
    thread: Option<JoinHandle<Result<Stats>>>,
    counter: ThreadCounter,
    schedule: Arc<ScheduleLink<Params>>,
    /// The last schedule that was sent to the loop.
    current: Schedule<Params>,
}

pub(crate) fn nanoseconds(duration: Duration) -> u64 {
    duration.as_nanos().try_into().unwrap_or(u64::MAX)
}

fn spawn<Params: 'static>(
    name: String,
    mut runner: Box<dyn Run<Params>>,
    counter: ThreadCounter,
    stop: Arc<AtomicBool>,
    events: Events,
) -> Result<JoinHandle<Result<Stats>>> {
    let run = move || {
        let result = run_until(&mut *runner, &counter, &stop, &events);
        if let Err(error) = &result {
            events(Event::Failed { message: error.to_string() });
        }
        result
    };
    std::thread::Builder::new().name(name).spawn(run).map_err(|error| Error::Io("cannot start a thread".into(), error))
}

/// The sides of the loops that the management layer uses.
pub(crate) struct Links {
    /// With the index of the loop.
    pub connectors: Vec<(Connector, usize)>,
    pub tables: Master,
    pub assets: Vec<AssetSender>,
    /// In nanoseconds.
    pub deadline_offset: Arc<AtomicU64>,
}

/// An instance whose loops run. Dropping it stops the loops.
pub struct Running<Params> {
    mxl: Arc<Instance>,
    /// With the index of the loop.
    connectors: Vec<(Connector, usize)>,
    tables: Master,
    assets: Vec<AssetSender>,
    /// In nanoseconds.
    deadline_offset: Arc<AtomicU64>,
    loops: Vec<RunningLoop<Params>>,
    stop: Arc<AtomicBool>,
}

impl<Params: Clone + Send + 'static> Running<Params> {
    pub(crate) fn start(
        mxl: Arc<Instance>,
        links: Links,
        parts: Vec<LoopParts<Params>>,
        schedule: Schedule<Params>,
        events: Events,
    ) -> Result<Self> {
        let Links { connectors, tables, assets, deadline_offset } = links;
        let loops = Vec::with_capacity(parts.len());
        let mut running = Self { mxl, connectors, tables, assets, loops, deadline_offset, stop: Arc::default() };
        for (position, LoopParts { runner, counter, schedule: link }) in parts.into_iter().enumerate() {
            link.incoming.send(Object::new(schedule.clone()));
            let name = format!("loop-{position}");
            let thread = spawn(name, runner, counter.clone(), running.stop.clone(), events.clone())?;
            running.loops.push(RunningLoop {
                thread: Some(thread),
                counter,
                schedule: link,
                current: schedule.clone(),
            });
        }
        Ok(running)
    }

    pub fn inputs(&self) -> impl Iterator<Item = &str> {
        self.connectors.iter().map(|(connector, _)| connector.name.as_str())
    }

    fn connector(&self, input: &str) -> Result<(&Connector, &ThreadCounter)> {
        self.connectors
            .iter()
            .find(|(connector, _)| connector.name == input)
            .map(|(connector, position)| (connector, &self.loops[*position].counter))
            .ok_or_else(|| Error::Setup(format!("there is no input {input}")))
    }

    /// Opens the flow and passes it to the loop. This can take 100 ms, and fails if the flow does
    /// not exist or if the input does not accept its format. The input then keeps its current flow.
    pub fn connect(&self, input: &str, flow_id: &str) -> Result<()> {
        self.pass(self.request(input, flow_id)?.open()?);
        Ok(())
    }

    /// The first part of `connect`, which another thread can do.
    pub fn request(&self, input: &str, flow_id: &str) -> Result<FlowRequest> {
        let (connector, counter) = self.connector(input)?;
        Ok(connector.request(&self.mxl, flow_id, counter))
    }

    /// The second part of `connect`. It does not block.
    pub fn pass(&self, flow: OpenFlow) {
        flow.pass();
    }

    /// Does not block.
    pub fn disconnect(&self, input: &str) -> Result<()> {
        let (connector, counter) = self.connector(input)?;
        connector.disconnect(counter);
        Ok(())
    }

    /// The flows that the loops do not use anymore. They must be released, because a flow that was
    /// closed can only be opened again after that.
    pub fn old_flows(&self) -> Vec<OldFlows> {
        self.connectors.iter().map(|(connector, _)| connector.old_flows()).collect()
    }

    /// Replaces the parameters of all loops from the first time in the schedule on. A loop that is
    /// behind this time uses the previous parameters until then.
    pub fn set_schedule(&mut self, schedule: Schedule<Params>) {
        for running in &mut self.loops {
            let progress = running.schedule.progress.load(Ordering::Relaxed);
            running.current = running.current.followed_by(&schedule, progress);
            running.schedule.incoming.collect();
            running.schedule.incoming.send(Object::new(running.current.clone()));
        }
    }

    /// Changes the time between a tick of a `timeline` loop and its deadline, and the maximum of this time in
    /// an `adaptive` loop. Other loops have no deadline.
    pub fn set_deadline_offset(&self, offset: Duration) {
        self.deadline_offset.store(nanoseconds(offset), Ordering::Relaxed);
    }

    pub fn has_tables(&self) -> bool {
        !self.tables.is_empty()
    }

    /// Changes rows of the tables. Each loop uses all of them from its next tick on. If a row is
    /// invalid, nothing changes. The first update must be a snapshot, and the loops start after it.
    /// Before it and after an invalid snapshot, other updates are ignored.
    pub fn update_tables(&mut self, update: TableUpdate) -> Result<TableResult, InvalidField> {
        self.tables.update(update)
    }

    /// Whether `collect_tables` has or will have memory to release.
    pub fn has_old_tables(&self) -> bool {
        self.tables.has_old_copies()
    }

    /// Releases table copies that the loops have replaced.
    pub fn collect_tables(&mut self) {
        self.tables.collect();
    }

    /// The names of the asset slots, and whether they must have an asset before their loop has ticks.
    pub fn asset_slots(&self) -> impl Iterator<Item = (&str, Need)> {
        self.assets.iter().map(|slot| (slot.definition.name.as_str(), slot.definition.need))
    }

    /// Checks the description of an asset and returns an object that loads its data on another thread.
    /// The paths in an error start in the message `Asset`.
    pub fn load(&self, slot: &str, spec: &AssetSpec) -> Result<AssetLoader, InvalidField> {
        let Some(sender) = self.assets.iter().find(|sender| sender.definition.name == slot) else {
            return Err(InvalidField::new("slot", format!("the function has no asset slot {slot}")));
        };
        sender.definition.loader(spec)
    }

    /// Passes an asset to the loop, and returns the version that `Event::Asset` has when the loop uses it.
    /// The asset must come from a loader for the same slot.
    pub fn pass_asset(&mut self, slot: &str, asset: LoadedAsset) -> Result<u64> {
        self.send_asset(slot, Some(asset))
    }

    /// Removes the asset from the slot. If the slot is required, its loop has no ticks until it gets
    /// another one.
    pub fn unload(&mut self, slot: &str) -> Result<u64> {
        self.send_asset(slot, None)
    }

    fn send_asset(&mut self, slot: &str, asset: Option<LoadedAsset>) -> Result<u64> {
        match self.assets.iter_mut().find(|sender| sender.definition.name == slot) {
            Some(sender) => Ok(sender.send(asset)),
            None => Err(Error::Setup(format!("there is no asset slot {slot}"))),
        }
    }

    /// Frees the assets that the loops have replaced. This can take a long time.
    pub fn collect_assets(&self) {
        self.assets.iter().for_each(AssetSender::collect);
    }

    /// Ends each loop after its current tick. Returns the statistics of the loops in the order
    /// of their declaration.
    pub fn stop(mut self) -> Result<Vec<Stats>> {
        self.end().into_iter().collect()
    }
}

impl<Params> Running<Params> {
    fn end(&mut self) -> Vec<Result<Stats>> {
        self.stop.store(true, Ordering::Relaxed);
        self.loops.iter().for_each(|running| running.counter.wake());
        self.loops
            .iter_mut()
            .filter_map(|running| running.thread.take())
            .map(|thread| thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
            .collect()
    }
}

impl<Params> Drop for Running<Params> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            self.end();
        }
    }
}
