//! The desired assets of an instance.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};

use ix_control::v1::{AssetStatus, asset_status::State, function_message::Message};
use ix_core::{AssetError, AssetLoader, Running};
use ix_proto::InvalidField;
use prost_types::Any;

use crate::backoff::Backoff;

/// Identifies the data and its description.
#[derive(Clone, PartialEq)]
pub struct Asset {
    pub sha256: [u8; 32],
    pub size: u64,
    pub info: Option<Any>,
}

impl Asset {
    pub fn loader<Params: Clone + Send + 'static>(
        &self,
        running: &Running<Params>,
        slot: &str,
    ) -> Result<AssetLoader, InvalidField> {
        running.load(slot, self.sha256, self.size, self.info.as_ref())
    }
}

/// The desired asset of a slot.
struct DesiredAsset {
    asset: Asset,
    /// The loop has no ticks while the slot is empty.
    required: bool,
    state: State,
    error: String,
    /// Is empty if the data is being loaded or is not needed.
    next_attempt: Option<Instant>,
    /// The time between the next failure and the attempt after it.
    backoff: Backoff,
}

impl DesiredAsset {
    fn new(asset: Asset, required: bool, passed: Option<&PassedAsset>) -> Self {
        let passed = passed.filter(|passed| passed.asset == asset);
        let is_active = passed.is_some_and(|passed| passed.active);
        Self {
            asset,
            required,
            state: if is_active { State::Active } else { State::Loading },
            error: String::new(),
            next_attempt: passed.is_none().then(Instant::now),
            backoff: Backoff::new(),
        }
    }

    fn message(&self, slot: &str) -> Message {
        Message::Asset(AssetStatus {
            slot: slot.into(),
            sha256: self.asset.sha256.into(),
            state: self.state.into(),
            error: self.error.clone(),
            required: self.required,
        })
    }
}

/// The last asset that was passed to the loop.
struct PassedAsset {
    asset: Asset,
    version: u64,
    active: bool,
}

/// The key is the slot.
#[derive(Default)]
pub struct Assets {
    desired: BTreeMap<String, DesiredAsset>,
    passed: BTreeMap<String, PassedAsset>,
    /// The slots with a transfer. There is only one for each slot, so that an older asset cannot replace a
    /// newer one.
    transfers: BTreeSet<String>,
}

impl Assets {
    /// Changes the desired assets. A slot keeps its asset until the new one is loaded.
    pub fn set<Params: Clone + Send + 'static>(
        &mut self,
        running: &mut Running<Params>,
        assets: Vec<(String, Asset)>,
    ) -> Vec<Message> {
        let mut messages = Vec::new();
        let mut old = std::mem::take(&mut self.desired);
        for (slot, asset) in assets {
            let unchanged = old.remove(&slot).filter(|desired| desired.asset == asset);
            let desired = unchanged.unwrap_or_else(|| {
                let desired = DesiredAsset::new(asset, running.is_required(&slot), self.passed.get(&slot));
                messages.push(desired.message(&slot));
                desired
            });
            self.desired.insert(slot, desired);
        }
        for slot in old.keys() {
            if self.passed.remove(slot).is_some()
                && let Err(error) = running.unload(slot)
            {
                tracing::error!("cannot remove the asset {slot}: {error}");
            }
        }
        messages
    }

    pub fn messages(&self) -> impl Iterator<Item = Message> {
        self.desired.iter().map(|(slot, desired)| desired.message(slot))
    }

    pub fn retry_now(&mut self) {
        for desired in self.desired.values_mut() {
            desired.next_attempt = desired.next_attempt.map(|_| Instant::now());
            desired.backoff.reset();
        }
    }

    pub fn next_attempt(&self) -> Option<Instant> {
        let waiting = self.desired.iter().filter(|(slot, _)| !self.transfers.contains(*slot));
        waiting.filter_map(|(_, desired)| desired.next_attempt).min()
    }

    /// `end_transfer` must be called when the transfer has ended.
    pub fn start_transfer(&mut self) -> Option<(String, Asset)> {
        let now = Instant::now();
        let waiting = self.desired.iter_mut().filter(|(slot, desired)| {
            !self.transfers.contains(*slot) && desired.next_attempt.is_some_and(|time| time <= now)
        });
        // Required assets first, because there is no output without them. Then the one that has waited for
        // the longest time.
        let (slot, desired) = waiting.min_by_key(|(_, desired)| (!desired.required, desired.next_attempt))?;
        desired.next_attempt = None;
        self.transfers.insert(slot.clone());
        Some((slot.clone(), desired.asset.clone()))
    }

    pub fn end_transfer(&mut self, slot: &str) {
        self.transfers.remove(slot);
    }

    pub fn needs_any(&self, slot: &str) -> bool {
        let passed = self.passed.get(slot).map(|passed| &passed.asset);
        self.desired.get(slot).is_some_and(|desired| passed != Some(&desired.asset))
    }

    pub fn handle_attempt(&mut self, slot: String, asset: Asset, result: Result<u64, AssetError>) -> Option<Message> {
        let desired = self.desired.get_mut(&slot).filter(|desired| desired.asset == asset);
        let error = match result {
            Ok(version) => {
                // The loop reports when it uses the asset.
                self.passed.insert(slot, PassedAsset { asset, version, active: false });
                desired?.next_attempt = None;
                return None;
            }
            Err(error) => error,
        };
        let desired = desired?;
        let (state, next_attempt) = match error {
            AssetError::Rejected(_) => (State::Rejected, None),
            AssetError::Failed(_) => (State::Failed, Some(Instant::now() + desired.backoff.next_delay())),
        };
        desired.next_attempt = next_attempt;
        let error = error.to_string();
        if (desired.state, &desired.error) == (state, &error) {
            return None;
        }
        tracing::warn!("cannot load the asset {slot}: {error}");
        desired.state = state;
        desired.error = error;
        Some(desired.message(&slot))
    }

    pub fn handle_active(&mut self, slot: &str, version: u64) -> Option<Message> {
        let passed = self.passed.get_mut(slot).filter(|passed| passed.version == version)?;
        passed.active = true;
        tracing::info!("the asset {slot} is active");
        let desired = self.desired.get_mut(slot).filter(|desired| desired.asset == passed.asset)?;
        desired.state = State::Active;
        desired.error.clear();
        Some(desired.message(slot))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_required_assets_first_and_one_transfer_for_each_slot() {
        let asset = |value| Asset { sha256: [value; 32], size: 1, info: None };
        let mut assets = Assets::default();
        for (slot, required) in [("a", false), ("b", true), ("c", false)] {
            assets.desired.insert(slot.into(), DesiredAsset::new(asset(0), required, None));
        }
        let start = |assets: &mut Assets| assets.start_transfer().map(|(slot, _)| slot);
        assert_eq!([(); 4].map(|()| start(&mut assets)), [Some("b".into()), Some("a".into()), Some("c".into()), None]);

        // The next asset of the slot waits for the end of the transfer.
        assets.desired.insert("b".into(), DesiredAsset::new(asset(1), true, None));
        assert_eq!((assets.next_attempt(), start(&mut assets)), (None, None));
        assets.end_transfer("b");
        assert!(assets.next_attempt().is_some());
        assert_eq!(start(&mut assets), Some("b".into()));

        // A failed asset waits for its next attempt.
        assets.end_transfer("b");
        assets.handle_attempt("b".into(), asset(1), Err(AssetError::Failed("test".into())));
        assert!(assets.next_attempt().is_some());
        assert_eq!(start(&mut assets), None);
    }
}
