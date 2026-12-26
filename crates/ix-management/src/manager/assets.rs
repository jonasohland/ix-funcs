//! The assets of an instance.

mod slot;

use std::{collections::BTreeMap, time::Instant};

use ix_control::v1::function_message::Message;
use ix_core::{AssetError, AssetSpec, LoadedAsset, Need, Running};

use self::slot::Slot;

pub struct Assets(Vec<Slot>);

impl Assets {
    pub fn new<'a>(slots: impl Iterator<Item = (&'a str, Need)>) -> Self {
        Self(slots.map(|(name, need)| Slot::new(name, need)).collect())
    }

    fn slot(&mut self, name: &str) -> Option<&mut Slot> {
        self.0.iter_mut().find(|slot| slot.name == name)
    }

    pub fn set<Params: Clone + Send + 'static>(
        &mut self,
        running: &mut Running<Params>,
        assets: Vec<(String, AssetSpec)>,
    ) -> Vec<Message> {
        let mut assets: BTreeMap<_, _> = assets.into_iter().collect();
        let mut messages = Vec::new();
        for slot in &mut self.0 {
            if let Some(spec) = assets.remove(&slot.name) {
                messages.extend(slot.set_desired(spec));
            } else if slot.clear()
                && let Err(error) = running.unload(&slot.name)
            {
                tracing::error!("cannot remove the asset {}: {error}", slot.name);
            }
        }
        messages
    }

    pub fn messages(&self) -> impl Iterator<Item = Message> {
        self.0.iter().filter_map(Slot::message)
    }

    pub fn retry_now(&mut self) {
        self.0.iter_mut().for_each(Slot::retry_now);
    }

    pub fn next_attempt(&self) -> Option<Instant> {
        self.0.iter().filter_map(Slot::next_attempt).min()
    }

    pub fn start_transfer(&mut self) -> Option<(String, AssetSpec)> {
        let now = Instant::now();
        let waiting = self.0.iter_mut().filter(|slot| slot.next_attempt().is_some_and(|time| time <= now));
        let slot = waiting.min_by_key(|slot| slot.priority())?;
        let spec = slot.start_transfer()?;
        Some((slot.name.clone(), spec))
    }

    pub fn needs_transfer(&self, slot: &str) -> bool {
        self.0.iter().any(|known| known.name == slot && known.is_outdated())
    }

    /// Passes a loaded asset to its loop if it is still needed. The result is empty if the transfer was
    /// cancelled.
    pub fn handle_loaded<Params: Clone + Send + 'static>(
        &mut self,
        running: &mut Running<Params>,
        slot: &str,
        spec: AssetSpec,
        result: Option<Result<LoadedAsset, AssetError>>,
    ) -> Option<Message> {
        let slot = self.slot(slot)?;
        slot.end_transfer();
        if !slot.is_outdated() {
            return None;
        }
        let passed = result?.and_then(|asset| {
            running.pass_asset(&slot.name, asset).map_err(|error| AssetError::Failed(error.to_string()))
        });
        match passed {
            Ok(version) => {
                slot.handle_passed(spec, version);
                None
            }
            Err(error) => slot.handle_error(&spec, error),
        }
    }

    pub fn handle_active(&mut self, slot: &str, version: u64) -> Option<Message> {
        self.slot(slot)?.handle_active(version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_required_assets_first_and_one_transfer_for_each_slot() {
        let spec = |value| AssetSpec { sha256: [value; 32], size: 1, info: None };
        let slots = [("a", Need::Optional), ("b", Need::Required), ("c", Need::Optional)];
        let mut assets = Assets::new(slots.into_iter());
        for (slot, _) in slots {
            assets.slot(slot).unwrap().set_desired(spec(0));
        }
        let start = |assets: &mut Assets| assets.start_transfer().map(|(slot, _)| slot);
        assert_eq!([(); 4].map(|()| start(&mut assets)), [Some("b".into()), Some("a".into()), Some("c".into()), None]);

        // The next asset of the slot waits for the end of the transfer.
        assets.slot("b").unwrap().set_desired(spec(1));
        assert_eq!((assets.next_attempt(), start(&mut assets)), (None, None));
        assets.slot("b").unwrap().end_transfer();
        assert!(assets.next_attempt().is_some());
        assert_eq!(start(&mut assets), Some("b".into()));

        // A failed asset waits for its next attempt.
        let slot = assets.slot("b").unwrap();
        slot.end_transfer();
        slot.handle_error(&spec(1), AssetError::Failed("test".into()));
        assert!(assets.next_attempt().is_some());
        assert_eq!(start(&mut assets), None);
    }
}
