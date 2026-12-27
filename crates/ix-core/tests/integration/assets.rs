use std::time::Duration;

use ix_core::{
    Asset, AssetSpec, Availability, Event, Need, Raw, Result, Running,
    processor::{Info, Processor},
    source::Source,
    video::Location,
};
use ix_testing::{
    Domain, follow, map_bytes,
    proto::{Pattern, native::ix_testing_pattern},
    read, write,
};
use sha2::{Digest, Sha256};

use crate::common::*;

/// Adds the first byte of the asset to the bytes of the input.
struct AddAsset(Asset<Raw<ix_testing_pattern>>);

impl Processor<u8, ()> for AddAsset {
    fn process(&mut self, info: Info<u8, ()>) -> Result<()> {
        let value = info.assets.get(self.0).expect("the slot is required").data()[0];
        map_bytes(&info, |_, byte| byte.wrapping_add(value));
        Ok(())
    }
}

#[test]
fn a_loop_waits_for_its_required_assets() {
    let domain = Domain::new();
    let mut writer = domain.create_flow(INPUT);
    write(&mut writer, 1000, 1);
    let mut setup = setup(&domain);
    let offset = setup
        .asset::<Pattern>("offset", Location::Host, 8, Need::Required, |info| Ok((info.width * info.height).into()))
        .unwrap();
    follow(&mut setup, &format(), vec![], vec![offset.id()], AddAsset(offset)).unwrap();
    let mut function = Function::new(setup);
    function.connect();
    let mut reader = domain.open_flow(OUTPUT);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(reader.check(1000).unwrap(), Availability::Pending);

    let load = |running: &Running<u8>, data: &[u8]| {
        let info = prost_types::Any::from_msg(&Pattern { width: Some(data.len() as u32), height: Some(1) }).unwrap();
        let spec = AssetSpec { sha256: Sha256::digest(data).into(), size: data.len() as u64, info: Some(info) };
        let mut loader = running.load("offset", &spec).unwrap();
        loader.write(data).unwrap();
        loader.finish().unwrap()
    };
    let changed = |version| Event::Asset { slot: "offset".into(), version };
    let spec = AssetSpec { sha256: [0; 32], size: 1, info: None };
    assert_eq!(function.running.load("x", &spec).err().unwrap().path, "slot");
    let asset = load(&function.running, &[10, 0]);
    assert_eq!(function.running.pass_asset("offset", asset).unwrap(), 1);
    assert_eq!(function.event(), changed(1));
    assert_eq!(read(&mut reader, 1000), Some(11));

    let asset = load(&function.running, &[20]);
    function.running.pass_asset("offset", asset).unwrap();
    assert_eq!(function.event(), changed(2));
    function.running.collect_assets();
    write(&mut writer, 1001, 1);
    assert_eq!(read(&mut reader, 1001), Some(21));

    function.running.unload("offset").unwrap();
    assert_eq!(function.event(), changed(3));
    write(&mut writer, 1002, 1);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(reader.check(1002).unwrap(), Availability::Pending);
    let asset = load(&function.running, &[30]);
    function.running.pass_asset("offset", asset).unwrap();
    assert_eq!(read(&mut reader, 1002), Some(31));
    assert_eq!(function.stop().grains, 3);
}
