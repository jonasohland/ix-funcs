//! Compares the desired state with the running instance and applies the difference.

mod assets;
mod connections;
mod desired;
mod flow_job;
mod instance;
mod status;
mod tables;

use std::{sync::Arc, time::Instant};

use ix_control::v1::{self, DesiredState, Result as Applied, TableUpdate, function_message::Message, result::Outcome};
use ix_core::{AssetError, AssetLoader, Event, LoadedAsset, MediaFunction, OpenFlow, mxl::Instance as Mxl};
use ix_proto::InvalidField;
use tokio::sync::mpsc;

use self::{
    desired::Desired,
    instance::{Environment, Instance},
};
pub use self::{
    flow_job::{FlowJob, Opened},
    instance::AssetKey,
};
use crate::control_plane::TableUser;

enum Failure {
    /// Nothing has changed.
    Rejected(InvalidField),
    Failed(ix_core::Error),
}

/// Owns the instance of the process. The functions block.
pub struct Manager<F: MediaFunction> {
    environment: Environment,
    instance: Option<Instance<F>>,
    /// The number of instances that were created.
    count: u64,
    messages: Vec<Message>,
    /// Flows that were opened, but are not needed anymore.
    unused: Vec<OpenFlow>,
}

impl<F: MediaFunction> Manager<F> {
    pub fn new(mxl: Arc<Mxl>, gpu: Option<i32>, events: mpsc::UnboundedSender<Event>) -> Self {
        Self {
            environment: Environment { mxl, gpu, events },
            instance: None,
            count: 0,
            messages: Vec::new(),
            unused: Vec::new(),
        }
    }

    /// The messages for the control plane since the last call.
    pub fn take_messages(&mut self) -> Vec<Message> {
        std::mem::take(&mut self.messages)
    }

    /// The last state that was applied, or 0 without an instance.
    pub fn revision(&self) -> u64 {
        self.instance.as_ref().map_or(0, |instance| instance.revision)
    }

    /// Reports the state of all inputs and assets to a new connection.
    pub fn report_all(&mut self) {
        self.messages = self.instance.as_mut().map(Instance::report_all).unwrap_or_default();
    }

    pub fn apply(&mut self, state: DesiredState) {
        let DesiredState { revision, instance } = state;
        let result = match instance {
            Some(instance) => self.apply_instance(revision, instance),
            None => {
                self.stop();
                Ok(())
            }
        };
        let (outcome, error) = match result {
            Ok(()) => (Outcome::Applied, String::new()),
            Err(Failure::Rejected(error)) => (Outcome::Rejected, error.to_string()),
            Err(Failure::Failed(error)) => (Outcome::Failed, error.to_string()),
        };
        if outcome != Outcome::Applied {
            tracing::warn!("revision {revision}: {}: {error}", outcome.as_str_name());
        }
        let instance = self.instance.as_ref().map(|instance| instance.spec.name.clone()).unwrap_or_default();
        self.messages.push(Message::Result(Applied { revision, outcome: outcome.into(), error, instance }));
    }

    fn apply_instance(&mut self, revision: u64, instance: v1::Instance) -> Result<(), Failure> {
        let desired = Desired::<F>::check(revision, instance).map_err(Failure::Rejected)?;
        let messages = match &mut self.instance {
            Some(instance) if instance.spec == desired.spec => instance.update(desired).map_err(Failure::Rejected)?,
            _ => self.replace_instance(desired).map_err(Failure::Failed)?,
        };
        self.messages.extend(messages);
        Ok(())
    }

    fn replace_instance(&mut self, desired: Desired<F>) -> Result<Vec<Message>, ix_core::Error> {
        // The new instance can have the same output flows, so the old one ends first.
        self.stop();
        self.count += 1;
        let (instance, messages) = Instance::create(self.count, desired, &self.environment)?;
        self.instance = Some(instance);
        Ok(messages)
    }

    pub fn stop(&mut self) {
        if let Some(instance) = self.instance.take() {
            instance.stop();
        }
    }

    pub fn handle(&mut self, event: Event) {
        if let Some(instance) = &mut self.instance {
            self.messages.extend(instance.handle(event));
        }
    }

    /// The time at which `next_flow_job` has something to do. Is empty if there is nothing.
    pub fn next_flow_job_time(&self) -> Option<Instant> {
        if !self.unused.is_empty() {
            return Some(Instant::now());
        }
        self.instance.as_ref()?.next_flow_job_time()
    }

    /// Must only be called if no job is running.
    pub fn next_flow_job(&mut self) -> FlowJob {
        let job = self.instance.as_mut().map(Instance::next_flow_job).unwrap_or_default();
        FlowJob { unused: std::mem::take(&mut self.unused), ..job }
    }

    /// Passes the flow to the loop if it is still needed.
    pub fn handle_opened(&mut self, Opened { key, result }: Opened) {
        match self.instance.as_mut().filter(|instance| instance.needs_flow(&key)) {
            Some(instance) => self.messages.extend(instance.handle_opened(&key.input, result)),
            None => self.unused.extend(result.ok()),
        }
    }

    /// The time at which `next_asset` has something to do. Is empty if there is nothing.
    pub fn next_asset_time(&self) -> Option<Instant> {
        self.instance.as_ref()?.assets.next_attempt()
    }

    /// Returns the next asset that must be loaded. `handle_loaded` must be called when its transfer has
    /// ended.
    pub fn next_asset(&mut self) -> Option<(AssetKey, AssetLoader)> {
        let (key, loader) = self.instance.as_mut()?.next_asset()?;
        match loader {
            Ok(loader) => Some((key, loader)),
            Err(error) => {
                self.handle_loaded(key, Some(Err(AssetError::Rejected(error))));
                None
            }
        }
    }

    /// Whether the asset is still needed. It is also needed if the slot has another desired asset,
    /// because frequent changes could otherwise prevent any asset from becoming active.
    pub fn needs_asset(&self, key: &AssetKey) -> bool {
        self.instance.as_ref().is_some_and(|instance| instance.needs_asset(key))
    }

    /// Passes a loaded asset to its loop if it is still needed. The result is empty if the transfer was
    /// cancelled.
    pub fn handle_loaded(&mut self, key: AssetKey, result: Option<Result<LoadedAsset, AssetError>>) {
        if let Some(instance) = self.instance.as_mut().filter(|instance| instance.number == key.instance) {
            self.messages.extend(instance.handle_loaded(key, result));
        }
    }

    pub fn table_user(&self) -> Option<TableUser> {
        self.instance.as_ref()?.table_user()
    }

    pub fn update_tables(&mut self, update: &TableUpdate) {
        if let Some(instance) = &mut self.instance {
            self.messages.extend(instance.update_tables(update));
        }
    }

    pub fn has_table_status(&self) -> bool {
        self.instance.as_ref().is_some_and(|instance| instance.tables.has_status())
    }

    pub fn report_tables(&mut self) {
        if let Some(instance) = &mut self.instance {
            self.messages.extend(instance.tables.take_status());
        }
    }

    pub fn has_old_tables(&self) -> bool {
        self.instance.as_ref().is_some_and(|instance| instance.running.has_old_tables())
    }

    pub fn collect_tables(&mut self) {
        if let Some(instance) = &mut self.instance {
            instance.running.collect_tables();
        }
    }
}
