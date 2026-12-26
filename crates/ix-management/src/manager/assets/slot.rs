use std::time::Instant;

use ix_control::v1::{AssetStatus, asset_status::State, function_message::Message};
use ix_core::{AssetError, AssetSpec, Need};

use crate::{backoff::Backoff, manager::status::Status};

pub struct Slot {
    pub name: String,
    need: Need,
    desired: Option<Desired>,
    passed: Option<Passed>,
    /// There is only one transfer at a time, so that an older asset cannot replace a newer one.
    is_loading: bool,
}

struct Desired {
    spec: AssetSpec,
    status: Status<State>,
    /// Is empty if the data is being loaded or is not needed.
    next_attempt: Option<Instant>,
    /// The time between the next failure and the attempt after it.
    backoff: Backoff,
}

/// The last asset that was passed to the loop.
struct Passed {
    spec: AssetSpec,
    version: u64,
    is_active: bool,
}

impl Slot {
    pub fn new(name: &str, need: Need) -> Self {
        Self { name: name.into(), need, desired: None, passed: None, is_loading: false }
    }

    pub fn message(&self) -> Option<Message> {
        let Desired { spec, status, .. } = self.desired.as_ref()?;
        Some(Message::Asset(AssetStatus {
            slot: self.name.clone(),
            sha256: spec.sha256.into(),
            state: status.state.into(),
            error: status.error.clone(),
            required: self.need == Need::Required,
        }))
    }

    /// The slot keeps its asset until the new one is loaded.
    pub fn set_desired(&mut self, spec: AssetSpec) -> Option<Message> {
        if self.desired.as_ref().is_some_and(|desired| desired.spec == spec) {
            return None;
        }
        let (state, next_attempt) = match self.passed.as_ref().filter(|passed| passed.spec == spec) {
            Some(passed) if passed.is_active => (State::Active, None),
            Some(_) => (State::Loading, None),
            None => (State::Loading, Some(Instant::now())),
        };
        self.desired = Some(Desired { spec, status: Status::new(state), next_attempt, backoff: Backoff::new() });
        self.message()
    }

    /// Returns whether the loop has an asset that must be removed.
    pub fn clear(&mut self) -> bool {
        self.desired = None;
        self.passed.take().is_some()
    }

    pub fn retry_now(&mut self) {
        let Some(desired) = &mut self.desired else { return };
        desired.backoff.reset();
        if desired.next_attempt.is_some() {
            desired.next_attempt = Some(Instant::now());
        }
    }

    pub fn next_attempt(&self) -> Option<Instant> {
        self.desired.as_ref().filter(|_| !self.is_loading)?.next_attempt
    }

    /// Required assets first, because there is no output without them. Then the one that has waited for
    /// the longest time.
    pub fn priority(&self) -> impl Ord + use<> {
        (self.need != Need::Required, self.next_attempt())
    }

    pub fn start_transfer(&mut self) -> Option<AssetSpec> {
        let desired = self.desired.as_mut()?;
        desired.next_attempt = None;
        self.is_loading = true;
        Some(desired.spec.clone())
    }

    pub fn end_transfer(&mut self) {
        self.is_loading = false;
    }

    pub fn is_outdated(&self) -> bool {
        let passed = self.passed.as_ref().map(|passed| &passed.spec);
        self.desired.as_ref().is_some_and(|desired| passed != Some(&desired.spec))
    }

    /// The loop reports when it uses the asset.
    pub fn handle_passed(&mut self, spec: AssetSpec, version: u64) {
        if let Some(desired) = self.desired_with(&spec) {
            desired.next_attempt = None;
        }
        self.passed = Some(Passed { spec, version, is_active: false });
    }

    pub fn handle_error(&mut self, spec: &AssetSpec, error: AssetError) -> Option<Message> {
        let desired = self.desired_with(spec)?;
        let state = match error {
            AssetError::Rejected(_) => {
                desired.next_attempt = None;
                State::Rejected
            }
            AssetError::Failed(_) => {
                desired.next_attempt = Some(Instant::now() + desired.backoff.next_delay());
                State::Failed
            }
        };
        if !desired.status.fail(state, &error) {
            return None;
        }
        tracing::warn!("cannot load the asset {}: {error}", self.name);
        self.message()
    }

    pub fn handle_active(&mut self, version: u64) -> Option<Message> {
        let passed = self.passed.as_mut().filter(|passed| passed.version == version)?;
        passed.is_active = true;
        tracing::info!("the asset {} is active", self.name);
        let desired = self.desired.as_mut().filter(|desired| desired.spec == passed.spec)?;
        desired.status = Status::new(State::Active);
        self.message()
    }

    fn desired_with(&mut self, spec: &AssetSpec) -> Option<&mut Desired> {
        self.desired.as_mut().filter(|desired| desired.spec == *spec)
    }
}
