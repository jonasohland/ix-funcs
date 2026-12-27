use std::{sync::Arc, time::Instant};

use ix_control::v1::{TableUpdate, function_message::Message};
use ix_core::{
    AssetError, AssetLoader, AssetSpec, Context, Event, LoadedAsset, MediaFunction, NativeParams, OpenFlow, Running,
    Setup, mxl::Instance as Mxl,
};
use ix_proto::InvalidField;
use tokio::sync::mpsc;

use super::{
    assets::Assets,
    connections::Connections,
    desired::{Desired, InstanceSpec, Slots},
    flow_job::{FlowJob, FlowKey},
    tables::Tables,
};
use crate::control_plane::TableUser;

pub struct Environment {
    pub mxl: Arc<Mxl>,
    pub gpu: Option<i32>,
    pub events: mpsc::UnboundedSender<Event>,
}

/// An asset that is being loaded for a slot of an instance.
pub struct AssetKey {
    pub instance: u64,
    slot: String,
    spec: AssetSpec,
}

pub struct Instance<F: MediaFunction> {
    /// Is different for each instance of the process.
    pub number: u64,
    /// The last state that was applied.
    pub revision: u64,
    pub spec: InstanceSpec<F::Config>,
    pub running: Running<NativeParams<F>>,
    connections: Connections,
    pub assets: Assets,
    pub tables: Tables,
    /// The loops have replaced flows.
    has_old_flows: bool,
}

impl<F: MediaFunction> Instance<F> {
    pub fn create(
        number: u64,
        desired: Desired<F>,
        environment: &Environment,
    ) -> Result<(Self, Vec<Message>), ix_core::Error> {
        let Desired { revision, spec, native, schedule, slots, deadline_offset } = desired;
        let mut setup = Setup::new(Context {
            mxl: environment.mxl.clone(),
            name: spec.name.clone(),
            gpu: environment.gpu,
            outputs: spec.outputs.iter().map(|flow| (flow.output.clone(), flow.flow_id.clone())).collect(),
            deadline_offset,
        });
        F::setup(&native, &mut setup)?;
        let events = environment.events.clone();
        let running = setup.start(schedule, move |event| {
            // This only fails when the process ends.
            let _ = events.send(event);
        })?;
        // The inputs and asset slots are only known now.
        slots.check(&running).map_err(|error| ix_core::Error::Setup(error.to_string()))?;
        tracing::info!("created the instance {}", spec.name);
        let mut instance = Self {
            number,
            revision,
            spec,
            connections: Connections::default(),
            assets: Assets::new(running.asset_slots()),
            tables: Tables::default(),
            running,
            has_old_flows: false,
        };
        let messages = instance.set_slots(slots);
        Ok((instance, messages))
    }

    pub fn update(&mut self, desired: Desired<F>) -> Result<Vec<Message>, InvalidField> {
        desired.slots.check(&self.running)?;
        self.running.set_schedule(desired.schedule);
        self.running.set_deadline_offset(desired.deadline_offset);
        self.revision = desired.revision;
        Ok(self.set_slots(desired.slots))
    }

    fn set_slots(&mut self, slots: Slots) -> Vec<Message> {
        let mut messages = self.connections.set(&self.running, slots.connections);
        messages.extend(self.assets.set(&mut self.running, slots.assets));
        messages
    }

    pub fn stop(self) {
        let name = self.spec.name;
        match self.running.stop() {
            Ok(loops) => {
                for stats in loops {
                    tracing::info!("stopped the instance {name}: {stats}");
                }
            }
            Err(error) => tracing::error!("the instance {name} has stopped with an error: {error}"),
        }
    }

    /// Returns the state of all inputs and assets for a new connection.
    pub fn report_all(&mut self) -> Vec<Message> {
        self.tables = Tables::default();
        // The new connection can have the data.
        self.assets.retry_now();
        self.connections.messages().chain(self.assets.messages()).collect()
    }

    pub fn handle(&mut self, event: Event) -> Option<Message> {
        match event {
            Event::Connected { input, flow_id } => {
                self.has_old_flows = true;
                self.connections.handle_connected(&input, &flow_id)
            }
            Event::Closed { input, flow_id } => {
                self.has_old_flows = true;
                self.connections.handle_closed(&input, &flow_id)
            }
            Event::Disconnected { .. } => {
                self.has_old_flows = true;
                None
            }
            Event::Asset { slot, version } => {
                self.running.collect_assets();
                self.assets.handle_active(&slot, version)
            }
            Event::Late { input } => {
                tracing::warn!("the input {input} is too late or has stopped, so the loop does not wait for it");
                None
            }
            Event::OnTime { input } => {
                tracing::info!("the loop waits for the input {input} again");
                None
            }
            Event::Failed { .. } => None,
        }
    }

    pub fn next_flow_job_time(&self) -> Option<Instant> {
        if self.has_old_flows { Some(Instant::now()) } else { self.connections.next_attempt() }
    }

    pub fn next_flow_job(&mut self) -> FlowJob {
        let mut job = FlowJob::default();
        if std::mem::take(&mut self.has_old_flows) {
            job.old = self.running.old_flows();
        }
        if let Some((input, flow_id)) = self.connections.start_attempt() {
            match self.running.request(&input, &flow_id) {
                Ok(request) => job.request = Some((FlowKey { instance: self.number, input, flow_id }, request)),
                Err(error) => tracing::error!("cannot open a flow for the input {input}: {error}"),
            }
        }
        job
    }

    pub fn needs_flow(&self, key: &FlowKey) -> bool {
        self.number == key.instance && self.connections.needs(&key.input, &key.flow_id)
    }

    pub fn handle_opened(&mut self, input: &str, result: ix_core::Result<OpenFlow>) -> Option<Message> {
        let result = result.map(|flow| self.running.pass(flow));
        self.connections.handle_attempt(input, result)
    }

    pub fn next_asset(&mut self) -> Option<(AssetKey, Result<AssetLoader, InvalidField>)> {
        let (slot, spec) = self.assets.start_transfer()?;
        let loader = self.running.load(&slot, &spec);
        Some((AssetKey { instance: self.number, slot, spec }, loader))
    }

    pub fn needs_asset(&self, key: &AssetKey) -> bool {
        self.number == key.instance && self.assets.needs_transfer(&key.slot)
    }

    pub fn handle_loaded(&mut self, key: AssetKey, result: Option<Result<LoadedAsset, AssetError>>) -> Option<Message> {
        self.assets.handle_loaded(&mut self.running, &key.slot, key.spec, result)
    }

    pub fn table_user(&self) -> Option<TableUser> {
        self.running.has_tables().then(|| TableUser {
            number: self.number,
            name: self.spec.name.clone(),
            revision: self.revision,
        })
    }

    pub fn update_tables(&mut self, update: &TableUpdate) -> Vec<Message> {
        self.tables.update(&mut self.running, update)
    }
}
