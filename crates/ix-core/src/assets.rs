//! Assets, which are blocks of data that the control plane replaces as a whole.

use std::{
    any::{Any, TypeId, type_name},
    marker::PhantomData,
    mem::{MaybeUninit, size_of},
    sync::Arc,
};

use ix_proto::{InvalidField, ToNative};
use prost::{Message, Name};
use sha2::{Digest, Sha256};

use crate::{
    Error, Result,
    exchange::{Exchange, Object},
    processor::AssetSlot,
    video::Location,
    wait::ThreadCounter,
};

/// Refers to an asset slot of the same `Setup`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssetId(pub(crate) usize);

/// Refers to an asset slot of the same `Setup`. `T` is the type of its assets.
#[derive(Debug)]
pub struct Asset<T> {
    id: AssetId,
    value: PhantomData<fn() -> T>,
}

impl<T> Clone for Asset<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Asset<T> {}

impl<T> Asset<T> {
    pub(crate) fn new(id: AssetId) -> Self {
        Self { id, value: PhantomData }
    }

    pub fn id(self) -> AssetId {
        self.id
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// The loop has no ticks while the slot is empty.
    Required,
    Optional,
}

/// Why an asset could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum AssetError {
    /// The data is not complete or not correct. Another transfer can succeed.
    #[error("{0}")]
    Failed(String),
    /// The function cannot use the data.
    #[error(transparent)]
    Rejected(InvalidField),
}

#[repr(align(64))]
struct Block {
    _bytes: [u8; 64],
}

/// Bytes with the alignment of a cache line.
#[derive(Default)]
struct Buffer {
    /// Only the capacity is used.
    blocks: Vec<MaybeUninit<Block>>,
    size: usize,
}

impl Buffer {
    fn reserve(&mut self, size: usize) {
        self.blocks.reserve_exact(size.div_ceil(size_of::<Block>()));
    }

    fn extend(&mut self, data: &[u8]) {
        assert!(data.len() <= self.blocks.capacity() * size_of::<Block>() - self.size);
        unsafe {
            let target = self.blocks.as_mut_ptr().cast::<u8>().add(self.size);
            target.copy_from_nonoverlapping(data.as_ptr(), data.len());
        }
        self.size += data.len();
    }

    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.blocks.as_ptr().cast(), self.size) }
    }
}

/// An asset without a conversion. `Info` is the C struct of its description.
pub struct Raw<Info> {
    pub info: Info,
    data: Buffer,
}

impl<Info> Raw<Info> {
    /// The address is a multiple of 64.
    pub fn data(&self) -> &[u8] {
        self.data.bytes()
    }
}

type Value = Box<dyn Any + Send>;
type Load = Box<dyn FnOnce(Buffer) -> std::result::Result<Value, InvalidField> + Send>;

type Prepare = dyn Fn(Option<&prost_types::Any>, usize) -> std::result::Result<Load, InvalidField> + Send + Sync;

/// An asset for the C API.
#[cfg_attr(not(feature = "gpu"), allow(dead_code))]
pub(crate) struct RawAsset {
    pub info: *const std::ffi::c_void,
    pub data: *const std::ffi::c_void,
    pub size: usize,
    pub version: u64,
}

fn address<T>(value: &T) -> *const std::ffi::c_void {
    std::ptr::from_ref(value).cast()
}

fn downcast<T: 'static>(value: &Value) -> &T {
    (**value).downcast_ref().expect("a slot has only assets of its type")
}

pub(crate) struct Definition {
    pub name: String,
    value_type: TypeId,
    max_size: usize,
    need: Need,
    /// Checks the description and the size, and returns the conversion of the data.
    prepare: Box<Prepare>,
    /// Is empty if a processor in C++ cannot use the assets.
    native: Option<Native>,
}

struct Native {
    slot: AssetSlot,
    #[cfg_attr(not(feature = "gpu"), allow(dead_code))]
    view: fn(&Value, u64) -> RawAsset,
}

impl Definition {
    fn new<T: 'static>(
        name: &str,
        max_size: usize,
        need: Need,
        prepare: impl Fn(Option<&prost_types::Any>, usize) -> std::result::Result<Load, InvalidField>
        + Send
        + Sync
        + 'static,
        native: Option<Native>,
    ) -> Result<Self> {
        if max_size == 0 {
            return Err(Error::Setup(format!("the maximum size of the asset slot {name} is 0")));
        }
        Ok(Self {
            name: name.into(),
            value_type: TypeId::of::<T>(),
            max_size,
            need,
            prepare: Box::new(prepare),
            native,
        })
    }

    pub fn raw<M>(
        name: &str,
        location: Location,
        max_size: usize,
        need: Need,
        size: impl Fn(&M::Native) -> u64 + Send + Sync + 'static,
    ) -> Result<Self>
    where
        M: Name + Default + ToNative<Native: Send + 'static>,
    {
        if location == Location::Gpu {
            return Err(Error::Unsupported("asset slots on the GPU are not implemented".into()));
        }
        let slot = AssetSlot { name: name.into(), location, info_size: size_of::<M::Native>(), object_size: 0 };
        let view = |value: &Value, version| {
            let raw = downcast::<Raw<M::Native>>(value);
            RawAsset { info: address(&raw.info), data: raw.data().as_ptr().cast(), size: raw.data().len(), version }
        };
        let prepare = move |info: Option<&prost_types::Any>, actual: usize| {
            let info = info.ok_or_else(|| InvalidField::missing("info"))?;
            let message: M = info.to_msg().map_err(|error| InvalidField::new("info", error.to_string()))?;
            let info = message.to_native().map_err(|error| error.within("info"))?;
            let expected = size(&info);
            if actual as u64 != expected {
                let reason = format!("{actual} bytes do not match the description, which needs {expected}");
                return Err(InvalidField::new("size", reason));
            }
            Ok(Box::new(move |data| Ok(Box::new(Raw { info, data }) as Value)) as Load)
        };
        Self::new::<Raw<M::Native>>(name, max_size, need, prepare, Some(Native { slot, view }))
    }

    pub fn object<T: Send + 'static>(
        name: &str,
        max_size: usize,
        need: Need,
        load: impl Fn(&[u8]) -> std::result::Result<T, InvalidField> + Send + Sync + 'static,
    ) -> Result<Self> {
        let load = Arc::new(load);
        let prepare = move |info: Option<&prost_types::Any>, _| {
            if info.is_some() {
                return Err(InvalidField::new("info", "the slot has no description"));
            }
            let load = load.clone();
            Ok(Box::new(move |data: Buffer| Ok(Box::new(load(data.bytes())?) as Value)) as Load)
        };
        Self::new::<T>(name, max_size, need, prepare, None)
    }

    pub fn message<M>(name: &str, max_size: usize, need: Need) -> Result<Self>
    where
        M: Message + Default + ToNative<Native: Send + 'static>,
    {
        let load =
            |data: &[u8]| M::decode(data).map_err(|error| InvalidField::new("data", error.to_string()))?.to_native();
        let object_size = size_of::<M::Native>();
        let slot = AssetSlot { name: name.into(), location: Location::Host, info_size: 0, object_size };
        let view = |value: &Value, version| RawAsset {
            info: std::ptr::null(),
            data: address(downcast::<M::Native>(value)),
            size: size_of::<M::Native>(),
            version,
        };
        Ok(Self { native: Some(Native { slot, view }), ..Self::object(name, max_size, need, load)? })
    }

    /// Is empty if a processor in C++ cannot use the assets.
    pub fn slot(&self) -> Option<AssetSlot> {
        self.native.as_ref().map(|native| native.slot.clone())
    }

    /// The paths in an error start in the message of the asset.
    pub fn loader(
        &self,
        sha256: [u8; 32],
        size: u64,
        info: Option<&prost_types::Any>,
    ) -> std::result::Result<AssetLoader, InvalidField> {
        let size = usize::try_from(size).ok().filter(|size| *size <= self.max_size).ok_or_else(|| {
            InvalidField::new("size", format!("{size} is above the maximum {} of the slot", self.max_size))
        })?;
        if size == 0 {
            return Err(InvalidField::new("size", "is 0"));
        }
        let load = (self.prepare)(info, size)?;
        Ok(AssetLoader { sha256, size, data: Buffer::default(), hash: Sha256::new(), load })
    }
}

/// Collects and checks the data of an asset. It does not need the instance, so another thread can use
/// it. The functions block.
pub struct AssetLoader {
    sha256: [u8; 32],
    size: usize,
    data: Buffer,
    hash: Sha256,
    load: Load,
}

impl AssetLoader {
    /// Adds the next part of the data.
    pub fn write(&mut self, data: &[u8]) -> std::result::Result<(), AssetError> {
        if data.len() > self.size - self.data.size {
            return Err(AssetError::Failed(format!("the data has more than {} bytes", self.size)));
        }
        if self.data.size == 0 {
            self.data.reserve(self.size);
        }
        self.hash.update(data);
        self.data.extend(data);
        Ok(())
    }

    /// Checks the complete data and converts it. This can take a long time.
    pub fn finish(self) -> std::result::Result<LoadedAsset, AssetError> {
        if self.data.size != self.size {
            let reason = format!("the data has {} bytes instead of {}", self.data.size, self.size);
            return Err(AssetError::Failed(reason));
        }
        if self.hash.finalize()[..] != self.sha256 {
            return Err(AssetError::Failed("the data has another SHA-256".into()));
        }
        (self.load)(self.data).map(LoadedAsset).map_err(AssetError::Rejected)
    }
}

/// An asset that no loop uses yet.
pub struct LoadedAsset(Value);

/// The content of a slot.
struct Content {
    version: u64,
    value: Option<Value>,
}

/// The part of a slot that the management layer uses.
pub(crate) struct AssetSender {
    pub definition: Arc<Definition>,
    exchange: Arc<Exchange<Content>>,
    version: u64,
}

impl AssetSender {
    /// Passes an asset to the loop, or removes the current one. Returns the new version of the slot.
    pub fn send(&mut self, asset: Option<LoadedAsset>, counter: &ThreadCounter) -> u64 {
        self.version += 1;
        let content = Content { version: self.version, value: asset.map(|asset| asset.0) };
        drop(self.exchange.send(Object::new(content)));
        counter.wake();
        self.version
    }

    pub fn collect(&self) {
        self.exchange.collect();
    }
}

struct Slot {
    id: AssetId,
    definition: Arc<Definition>,
    current: Box<Object<Content>>,
    exchange: Arc<Exchange<Content>>,
}

/// The assets of a loop. They only change between two ticks.
pub struct Assets(Vec<Slot>);

pub(crate) fn assets(definitions: Vec<(AssetId, Arc<Definition>)>) -> (Vec<AssetSender>, Assets) {
    let (senders, slots) = definitions
        .into_iter()
        .map(|(id, definition)| {
            let exchange = Arc::<Exchange<Content>>::default();
            let sender = AssetSender { definition: definition.clone(), exchange: exchange.clone(), version: 0 };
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

    #[cfg(feature = "gpu")]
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

#[cfg(test)]
mod tests {
    use ix_proto::v1::Rational;
    use prost_types::Any;

    use super::*;

    const RAW: Asset<Raw<<Rational as ToNative>::Native>> = Asset { id: AssetId(0), value: PhantomData };
    const TEXT: Asset<String> = Asset { id: AssetId(1), value: PhantomData };

    fn definitions() -> [Definition; 2] {
        let text =
            |data: &[u8]| String::from_utf8(data.into()).map_err(|error| InvalidField::new("text", error.to_string()));
        [
            Definition::raw::<Rational>("raw", Location::Host, 100, Need::Required, |info| info.numerator.into())
                .unwrap(),
            Definition::object("text", 100, Need::Optional, text).unwrap(),
        ]
    }

    fn info(size: u32) -> Any {
        Any::from_msg(&Rational { numerator: Some(size), denominator: Some(1) }).unwrap()
    }

    fn sha256(data: &[u8]) -> [u8; 32] {
        Sha256::digest(data).into()
    }

    fn load(definition: &Definition, data: &[u8], info: Option<&Any>) -> std::result::Result<LoadedAsset, AssetError> {
        let mut loader = definition.loader(sha256(data), data.len() as u64, info).unwrap();
        data.chunks(3).try_for_each(|chunk| loader.write(chunk))?;
        loader.finish()
    }

    #[test]
    fn checks_the_description() {
        let [raw, text] = definitions();
        let error = |definition: &Definition, size, info: Option<Any>| {
            definition.loader([0; 32], size, info.as_ref()).err().unwrap().to_string()
        };
        assert_eq!(error(&raw, 101, Some(info(101))), "size: 101 is above the maximum 100 of the slot");
        assert_eq!(error(&raw, 0, Some(info(0))), "size: is 0");
        assert_eq!(error(&raw, 9, Some(info(10))), "size: 9 bytes do not match the description, which needs 10");
        assert_eq!(error(&raw, 10, None), "info: is missing");
        assert!(error(&raw, 10, Some(Any::default())).starts_with("info: "));
        let incomplete = Any::from_msg(&Rational::default()).unwrap();
        assert_eq!(error(&raw, 10, Some(incomplete)), "info.numerator: is missing");
        assert_eq!(error(&text, 10, Some(info(10))), "info: the slot has no description");
        assert!(Definition::message::<Rational>("empty", 0, Need::Optional).is_err());
        assert!(matches!(
            Definition::raw::<Rational>("gpu", Location::Gpu, 1, Need::Optional, |_| 1),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn checks_the_data() {
        let [_, text] = definitions();
        let failure = |data: &[u8]| {
            let mut loader = text.loader(sha256(b"four"), 4, None).unwrap();
            match loader.write(data).and_then(|()| loader.finish().map(drop)) {
                Err(AssetError::Failed(reason)) => reason,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(failure(b"three"), "the data has more than 4 bytes");
        assert_eq!(failure(b"two"), "the data has 3 bytes instead of 4");
        assert_eq!(failure(b"FOUR"), "the data has another SHA-256");
        assert_eq!(failure(b""), "the data has 0 bytes instead of 4");
        assert!(matches!(load(&text, &[0xff], None), Err(AssetError::Rejected(error)) if error.path == "text"));
    }

    #[test]
    fn passes_assets_to_the_loop() {
        let definitions = definitions().map(Arc::new);
        let own = definitions.iter().enumerate().map(|(id, definition)| (AssetId(id), definition.clone()));
        let (mut senders, mut assets) = assets(own.collect());
        let counter = ThreadCounter::default();
        let mut changes = Vec::new();
        assert!(!assets.ready());

        let data: Vec<u8> = (0..100).collect();
        let raw = load(&definitions[0], &data, Some(&info(100))).unwrap();
        assert_eq!(senders[0].send(Some(raw), &counter), 1);
        assert_eq!(counter.load(), 1);
        for text in ["one", "two"] {
            senders[1].send(Some(load(&definitions[1], text.as_bytes(), None).unwrap()), &counter);
        }
        assert!(assets.get(TEXT).is_none());
        assets.update(|slot, version| changes.push((slot.to_owned(), version)));
        assert_eq!(changes, [("raw".to_owned(), 1), ("text".to_owned(), 2)]);
        assert!(assets.ready());
        let raw = assets.get(RAW).unwrap();
        assert_eq!((raw.data(), raw.info.numerator), (&data[..], 100));
        assert_eq!(raw.data().as_ptr() as usize % 64, 0);
        assert_eq!((assets.get(TEXT).unwrap().as_str(), assets.version(TEXT)), ("two", 2));

        senders[0].send(None, &counter);
        assets.update(|_, _| ());
        assert!(!assets.ready() && assets.get(RAW).is_none());
        assert_eq!(assets.version(RAW), 2);
        assets.update(|_, _| panic!("nothing has changed"));
    }

    #[test]
    fn the_management_layer_frees_an_old_asset() {
        let object = Arc::new(());
        let definition = Definition::object("object", 1, Need::Required, {
            let object = object.clone();
            move |_| Ok(object.clone())
        });
        let definition = Arc::new(definition.unwrap());
        let (mut senders, mut assets) = assets(vec![(AssetId(0), definition.clone())]);
        let counter = ThreadCounter::default();
        for _ in 0..2 {
            senders[0].send(Some(load(&definition, b"1", None).unwrap()), &counter);
            assets.update(|_, _| ());
        }
        // One is in this test, one in the definition, and two are assets.
        assert_eq!(Arc::strong_count(&object), 4);
        senders[0].collect();
        assert_eq!(Arc::strong_count(&object), 3);
        senders[0].send(Some(load(&definition, b"1", None).unwrap()), &counter);
        senders[0].send(None, &counter);
        assert_eq!(Arc::strong_count(&object), 3);
    }

    #[test]
    fn converts_a_message() {
        let definition = Arc::new(Definition::message::<Rational>("rate", 100, Need::Required).unwrap());
        let (mut senders, mut assets) = assets(vec![(AssetId(0), definition.clone())]);
        let data = Rational { numerator: Some(50), denominator: Some(1) }.encode_to_vec();
        senders[0].send(Some(load(&definition, &data, None).unwrap()), &ThreadCounter::default());
        assets.update(|_, _| ());
        let rate: Asset<<Rational as ToNative>::Native> = Asset::new(AssetId(0));
        assert_eq!(assets.get(rate).unwrap().numerator, 50);

        let incomplete = Rational { numerator: None, denominator: Some(1) }.encode_to_vec();
        let error = load(&definition, &incomplete, None).err().unwrap();
        assert_eq!(error.to_string(), "numerator: is missing");
    }
}
