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
    let raw = AssetKind::raw::<Rational>(Location::Host, |info| Ok(info.numerator.into())).unwrap();
    let text =
        |data: &[u8]| String::from_utf8(data.into()).map_err(|error| InvalidField::new("text", error.to_string()));
    [
        AssetDefinition::new("raw", 100, Need::Required, raw).unwrap(),
        AssetDefinition::new("text", 100, Need::Optional, AssetKind::object(text)).unwrap(),
    ]
}

fn info(size: u32) -> Any {
    Any::from_msg(&Rational { numerator: Some(size), denominator: Some(1) }).unwrap()
}

fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

fn spec(data: &[u8], info: Option<&Any>) -> AssetSpec {
    AssetSpec { sha256: sha256(data), size: data.len() as u64, info: info.cloned() }
}

fn load(definition: &AssetDefinition, data: &[u8], info: Option<&Any>) -> Result<LoadedAsset, AssetError> {
    let mut loader = definition.loader(&spec(data, info)).unwrap();
    data.chunks(3).try_for_each(|chunk| loader.write(chunk))?;
    loader.finish()
}

#[test]
fn checks_the_description() {
    let [raw, text] = definitions();
    let error = |definition: &AssetDefinition, size, info: Option<Any>| {
        definition.loader(&AssetSpec { sha256: [0; 32], size, info }).err().unwrap().to_string()
    };
    assert_eq!(error(&raw, 101, Some(info(101))), "size: 101 is above the maximum 100 of the slot");
    assert_eq!(error(&raw, 0, Some(info(0))), "size: is 0");
    assert_eq!(error(&raw, 9, Some(info(10))), "size: 9 bytes do not match the description, which needs 10");
    assert_eq!(error(&raw, 10, None), "info: is missing");
    assert!(error(&raw, 10, Some(Any::default())).starts_with("info: "));
    let incomplete = Any::from_msg(&Rational::default()).unwrap();
    assert_eq!(error(&raw, 10, Some(incomplete)), "info.numerator: is missing");
    assert_eq!(error(&text, 10, Some(info(10))), "info: the slot has no description");
    let wrong = AssetKind::raw::<Rational>(Location::Host, |_| Err(InvalidField::new("numerator", "is wrong")));
    let wrong = AssetDefinition::new("wrong", 100, Need::Optional, wrong.unwrap()).unwrap();
    assert_eq!(error(&wrong, 10, Some(info(10))), "info.numerator: is wrong");
    assert!(AssetDefinition::new("empty", 0, Need::Optional, AssetKind::message::<Rational>(|_| Ok(()))).is_err());
    assert!(matches!(AssetKind::raw::<Rational>(Location::Gpu, |_| Ok(1)), Err(Error::Unsupported(_))));
}

#[test]
fn checks_the_data() {
    let [_, text] = definitions();
    let failure = |data: &[u8]| {
        let mut loader = text.loader(&spec(b"four", None)).unwrap();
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
    let counter = ThreadCounter::default();
    let (mut senders, mut assets) = assets(own.collect(), &counter);
    let mut changes = Vec::new();
    assert!(!assets.ready());

    let data: Vec<u8> = (0..100).collect();
    let raw = load(&definitions[0], &data, Some(&info(100))).unwrap();
    assert_eq!(senders[0].send(Some(raw)), 1);
    assert_eq!(counter.load(), 1);
    for text in ["one", "two"] {
        senders[1].send(Some(load(&definitions[1], text.as_bytes(), None).unwrap()));
    }
    assert!(assets.get(TEXT).is_none());
    assets.update(|slot, version| changes.push((slot.to_owned(), version)));
    assert_eq!(changes, [("raw".to_owned(), 1), ("text".to_owned(), 2)]);
    assert!(assets.ready());
    let raw = assets.get(RAW).unwrap();
    assert_eq!((raw.data(), raw.info.numerator), (&data[..], 100));
    assert_eq!(raw.data().as_ptr() as usize % 64, 0);
    assert_eq!((assets.get(TEXT).unwrap().as_str(), assets.version(TEXT)), ("two", 2));

    senders[0].send(None);
    assets.update(|_, _| ());
    assert!(!assets.ready() && assets.get(RAW).is_none());
    assert_eq!(assets.version(RAW), 2);
    assets.update(|_, _| panic!("nothing has changed"));
}

#[test]
fn the_management_layer_frees_an_old_asset() {
    let object = Arc::new(());
    let kind = AssetKind::object({
        let object = object.clone();
        move |_| Ok(object.clone())
    });
    let definition = Arc::new(AssetDefinition::new("object", 1, Need::Required, kind).unwrap());
    let (mut senders, mut assets) = assets(vec![(AssetId(0), definition.clone())], &ThreadCounter::default());
    for _ in 0..2 {
        senders[0].send(Some(load(&definition, b"1", None).unwrap()));
        assets.update(|_, _| ());
    }
    // One is in this test, one in the definition, and two are assets.
    assert_eq!(Arc::strong_count(&object), 4);
    senders[0].collect();
    assert_eq!(Arc::strong_count(&object), 3);
    senders[0].send(Some(load(&definition, b"1", None).unwrap()));
    senders[0].send(None);
    assert_eq!(Arc::strong_count(&object), 3);
}

#[test]
fn converts_a_message() {
    let check = |rate: &<Rational as ToNative>::Native| match rate.numerator < rate.denominator {
        true => Err(InvalidField::new("numerator", "is below the denominator")),
        false => Ok(()),
    };
    let definition =
        Arc::new(AssetDefinition::new("rate", 100, Need::Required, AssetKind::message::<Rational>(check)).unwrap());
    let (mut senders, mut assets) = assets(vec![(AssetId(0), definition.clone())], &ThreadCounter::default());
    let data = Rational { numerator: Some(50), denominator: Some(1) }.encode_to_vec();
    senders[0].send(Some(load(&definition, &data, None).unwrap()));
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
    let definition = AssetDefinition::new("atlas", 100, Need::Required, AssetKind::converted(double)).unwrap();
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
    assert_eq!(definition.loader(&spec(b"1", Some(&info(1)))).err().unwrap().path, "info");
}

#[test]
fn copies_data_to_an_aligned_buffer() {
    let data: Vec<u8> = (0..100).collect();
    let buffer = AssetBuffer::from(&data[1..]);
    assert_eq!((buffer.bytes(), buffer.bytes().as_ptr() as usize % 64), (&data[1..], 0));
    assert!(AssetBuffer::zeroed(0).bytes().is_empty());
}
