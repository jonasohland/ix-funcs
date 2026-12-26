use std::sync::Arc;

use ix_proto::{ToNative, v1::Rational};
use prost::Message;
use prost_types::Any;
use sha2::{Digest, Sha256};

use super::*;
use crate::{Error, Result, video::Location, wait::ThreadCounter};

const RAW: Asset<Raw<<Rational as ToNative>::Native>> = Asset { id: AssetId(0), value: PhantomData };
const TEXT: Asset<String> = Asset { id: AssetId(1), value: PhantomData };

fn definitions() -> [AssetDefinition; 2] {
    let text =
        |data: &[u8]| String::from_utf8(data.into()).map_err(|error| InvalidField::new("text", error.to_string()));
    [
        AssetDefinition::raw::<Rational>("raw", Location::Host, 100, Need::Required, |info| info.numerator.into())
            .unwrap(),
        AssetDefinition::object("text", 100, Need::Optional, text).unwrap(),
    ]
}

fn info(size: u32) -> Any {
    Any::from_msg(&Rational { numerator: Some(size), denominator: Some(1) }).unwrap()
}

fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

fn load(definition: &AssetDefinition, data: &[u8], info: Option<&Any>) -> Result<LoadedAsset, AssetError> {
    let mut loader = definition.loader(sha256(data), data.len() as u64, info).unwrap();
    data.chunks(3).try_for_each(|chunk| loader.write(chunk))?;
    loader.finish()
}

#[test]
fn checks_the_description() {
    let [raw, text] = definitions();
    let error = |definition: &AssetDefinition, size, info: Option<Any>| {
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
    assert!(AssetDefinition::message::<Rational>("empty", 0, Need::Optional, |_| Ok(())).is_err());
    assert!(matches!(
        AssetDefinition::raw::<Rational>("gpu", Location::Gpu, 1, Need::Optional, |_| 1),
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
    let definition = AssetDefinition::object("object", 1, Need::Required, {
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
    let check = |rate: &<Rational as ToNative>::Native| match rate.numerator < rate.denominator {
        true => Err(InvalidField::new("numerator", "is below the denominator")),
        false => Ok(()),
    };
    let definition = Arc::new(AssetDefinition::message::<Rational>("rate", 100, Need::Required, check).unwrap());
    let (mut senders, mut assets) = assets(vec![(AssetId(0), definition.clone())]);
    let data = Rational { numerator: Some(50), denominator: Some(1) }.encode_to_vec();
    senders[0].send(Some(load(&definition, &data, None).unwrap()), &ThreadCounter::default());
    assets.update(|_, _| ());
    let rate: Asset<<Rational as ToNative>::Native> = Asset::new(AssetId(0));
    assert_eq!(assets.get(rate).unwrap().numerator, 50);

    let incomplete = Rational { numerator: None, denominator: Some(1) }.encode_to_vec();
    let error = load(&definition, &incomplete, None).err().unwrap();
    assert_eq!(error.to_string(), "numerator: is missing");
    let wrong = Rational { numerator: Some(1), denominator: Some(2) }.encode_to_vec();
    let error = load(&definition, &wrong, None).err().unwrap();
    assert_eq!(error.to_string(), "numerator: is below the denominator");
}

#[test]
fn converts_data_for_a_native_processor() {
    type Info = <Rational as ToNative>::Native;
    // Each byte becomes two.
    let double = |data: &[u8]| {
        if data[0] == 0 {
            return Err(InvalidField::new("data", "starts with 0"));
        }
        let mut result = AssetBuffer::zeroed(data.len() * 2);
        for (index, byte) in data.iter().enumerate() {
            result.bytes_mut()[index * 2 + 1] = *byte;
        }
        let info = Rational { numerator: Some(data.len() as u32), denominator: Some(2) };
        Ok(Raw::new(info.to_native()?, result))
    };
    let definition = AssetDefinition::converted("atlas", 100, Need::Required, double).unwrap();
    let slot = definition.slot().unwrap();
    assert_eq!((slot.name.as_str(), slot.location), ("atlas", Location::Host));
    assert_eq!((slot.info_size, slot.object_size), (size_of::<Info>(), 0));

    let LoadedAsset(value) = load(&definition, &[1, 2, 3], None).unwrap();
    let raw = (definition.native.as_ref().unwrap().view)(&value, 7);
    assert_eq!((raw.size, raw.version, raw.data as usize % 64), (6, 7, 0));
    let data = unsafe { std::slice::from_raw_parts(raw.data.cast::<u8>(), raw.size) };
    assert_eq!(data, [0, 1, 0, 2, 0, 3]);
    let native = unsafe { &*raw.info.cast::<Info>() };
    assert_eq!((native.numerator, native.denominator), (3, 2));

    assert!(matches!(load(&definition, &[0], None), Err(AssetError::Rejected(error)) if error.path == "data"));
    assert_eq!(definition.loader([0; 32], 1, Some(&info(1))).err().unwrap().path, "info");
}

#[test]
fn copies_data_to_an_aligned_buffer() {
    let data: Vec<u8> = (0..100).collect();
    let buffer = AssetBuffer::from(&data[1..]);
    assert_eq!((buffer.bytes(), buffer.bytes().as_ptr() as usize % 64), (&data[1..], 0));
    assert!(AssetBuffer::zeroed(0).bytes().is_empty());
}
