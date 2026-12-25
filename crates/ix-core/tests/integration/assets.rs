use std::time::Duration;

use ix_core::{
    Asset, Availability, Event, Need, Raw, Result, Running,
    processor::{Info, Processor},
    sink::FlowSink,
    source::FlowSource,
    video::Location,
};
use sha2::{Digest, Sha256};

use crate::common::*;

/// Adds the first byte of the asset to the bytes of the input.
struct AddAsset(Asset<Raw<u32>>);

impl Processor<u8, ()> for AddAsset {
    fn process(&mut self, info: Info<u8, ()>) -> Result<()> {
        let value = info.assets.get(self.0).expect("the slot is required").data()[0];
        for offset in 0..info.inputs[0].layout.size() {
            unsafe {
                *info.outputs[0].planes[0].add(offset) = (*info.inputs[0].planes[0].add(offset)).wrapping_add(value)
            };
        }
        Ok(())
    }
}

#[test]
fn a_loop_waits_for_its_required_assets() {
    let domain = Domain::new("assets");
    let instance = domain.open();
    let mut writer = FlowSink::create(instance.clone(), &definition(INPUT)).unwrap();
    write(&mut writer, 1000, 1);
    let mut setup = setup(&domain);
    let offset = setup.asset::<Row>("offset", Location::Host, 8, Need::Required, |size| (*size).into()).unwrap();
    follow(&mut setup, vec![offset.id()], AddAsset(offset));
    let mut function = Function::new(setup);
    function.connect();
    let mut reader = FlowSource::open(instance, OUTPUT).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(reader.check(1000).unwrap(), Availability::Pending);

    let load = |running: &Running<u8>, data: &[u8]| {
        let info = prost_types::Any::from_msg(&Row { value: Some(data.len() as u32) }).unwrap();
        let mut loader = running.load("offset", Sha256::digest(data).into(), data.len() as u64, Some(&info)).unwrap();
        loader.write(data).unwrap();
        loader.finish().unwrap()
    };
    let changed = |version| Event::Asset { slot: "offset".into(), version };
    assert_eq!(function.running.load("x", [0; 32], 1, None).err().unwrap().path, "slot");
    let asset = load(&function.running, &[10, 0]);
    assert_eq!(function.running.pass_asset("offset", asset).unwrap(), 1);
    assert_eq!(function.event(), changed(1));
    assert_eq!(wait_for(&mut reader, 1000), Availability::Ready);
    assert_eq!(first_byte(&mut reader, 1000), 11);

    let asset = load(&function.running, &[20]);
    function.running.pass_asset("offset", asset).unwrap();
    assert_eq!(function.event(), changed(2));
    function.running.collect_assets();
    write(&mut writer, 1001, 1);
    assert_eq!(wait_for(&mut reader, 1001), Availability::Ready);
    assert_eq!(first_byte(&mut reader, 1001), 21);

    function.running.unload("offset").unwrap();
    assert_eq!(function.event(), changed(3));
    write(&mut writer, 1002, 1);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(reader.check(1002).unwrap(), Availability::Pending);
    let asset = load(&function.running, &[30]);
    function.running.pass_asset("offset", asset).unwrap();
    assert_eq!(wait_for(&mut reader, 1002), Availability::Ready);
    assert_eq!(first_byte(&mut reader, 1002), 31);
    assert_eq!(function.stop().grains, 3);
}
