use std::{
    any::{TypeId, type_name},
    sync::Arc,
};

#[cfg(feature = "native")]
use super::native::RawAsset;
use super::{
    Asset, AssetDefinition, AssetId, LoadedAsset, Need,
    kind::{Value, downcast},
};
use crate::{
    exchange::{Exchange, Object},
    wait::ThreadCounter,
};

/// The content of a slot.
struct Content {
    version: u64,
    value: Option<Value>,
}

/// The part of a slot that the management layer uses.
pub(crate) struct AssetSender {
    pub definition: Arc<AssetDefinition>,
    exchange: Arc<Exchange<Content>>,
    version: u64,
    counter: ThreadCounter,
}

impl AssetSender {
    /// Passes an asset to the loop, or removes the current one. Returns the new version of the slot.
    pub fn send(&mut self, asset: Option<LoadedAsset>) -> u64 {
        self.version += 1;
        let content = Content { version: self.version, value: asset.map(|asset| asset.0) };
        drop(self.exchange.send(Object::new(content)));
        self.counter.wake();
        self.version
    }

    pub fn collect(&self) {
        self.exchange.collect();
    }
}

struct Slot {
    id: AssetId,
    definition: Arc<AssetDefinition>,
    current: Box<Object<Content>>,
    exchange: Arc<Exchange<Content>>,
}

/// The assets of a loop. They only change between two ticks.
pub struct Assets(Vec<Slot>);

pub(crate) fn assets(
    definitions: Vec<(AssetId, Arc<AssetDefinition>)>,
    counter: &ThreadCounter,
) -> (Vec<AssetSender>, Assets) {
    let (senders, slots) = definitions
        .into_iter()
        .map(|(id, definition)| {
            let exchange = Arc::<Exchange<Content>>::default();
            let sender = AssetSender {
                definition: definition.clone(),
                exchange: exchange.clone(),
                version: 0,
                counter: counter.clone(),
            };
            (sender, Slot { id, definition, current: Object::new(Content { version: 0, value: None }), exchange })
        })
        .unzip();
    (senders, Assets(slots))
}

impl Assets {
    fn slot<T: 'static>(&self, asset: Asset<T>) -> &Slot {
        let slot = self.0.iter().find(|slot| slot.id == asset.id).expect("the loop does not have this asset slot");
        let is_correct = slot.definition.value_type == TypeId::of::<T>();
        assert!(is_correct, "the assets are not of the type {}", type_name::<T>());
        slot
    }

    /// Is empty if the slot is empty, which is only possible for optional slots. Panics if the loop does
    /// not have the slot.
    pub fn get<T: 'static>(&self, asset: Asset<T>) -> Option<&T> {
        self.slot(asset).current.value.as_ref().map(downcast)
    }

    /// Is different after each change of the slot.
    pub fn version<T: 'static>(&self, asset: Asset<T>) -> u64 {
        self.slot(asset).current.version
    }

    #[cfg(feature = "native")]
    pub(crate) fn raw(&self) -> impl Iterator<Item = RawAsset> {
        self.0.iter().filter_map(|slot| {
            let version = slot.current.version;
            let view = slot.definition.native.as_ref()?.view;
            Some(match &slot.current.value {
                Some(value) => view(value, version),
                None => RawAsset { info: std::ptr::null(), data: std::ptr::null(), size: 0, version },
            })
        })
    }

    /// Whether all required slots have an asset.
    pub(crate) fn ready(&self) -> bool {
        self.0.iter().all(|slot| slot.definition.need == Need::Optional || slot.current.value.is_some())
    }

    /// Takes new assets, and calls the function with the name and the version of each slot that has
    /// changed. Must not be called while a tick uses the current assets.
    pub(crate) fn update(&mut self, mut changed: impl FnMut(&str, u64)) {
        for slot in &mut self.0 {
            if let Some(new) = slot.exchange.take() {
                slot.exchange.give_back(std::mem::replace(&mut slot.current, new));
                changed(&slot.definition.name, slot.current.version);
            }
        }
    }
}
