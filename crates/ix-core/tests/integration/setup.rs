use ix_core::{
    Asset, AssetId, Error, Loop, Need, Result, Schedule, Select, Setup, Tables, Tick,
    processor::{Info, MediaKind, Processor, Slot, Slots},
    setup::{InputId, OutputId},
    video::{Accepts, Location},
};
use ix_proto::v1::Rational;
use ix_testing::{Domain, proto::Offset};

use crate::common::*;

fn message<T>(result: Result<T>) -> String {
    match result.err() {
        Some(Error::Setup(message)) => message,
        other => panic!("{other:?}"),
    }
}

fn accepts() -> Accepts {
    Accepts::Only(format())
}

fn slots(setup: &mut Setup<u8>) -> (InputId, OutputId) {
    let input = setup.video_input("input", Location::Host, accepts()).unwrap();
    let output = setup.video_output("output", Location::Host, &format()).unwrap();
    (input, output)
}

fn try_follow(
    setup: &mut Setup<u8>,
    (input, output): (InputId, OutputId),
    assets: Vec<AssetId>,
    process: impl Processor<u8, ()> + 'static,
) -> Result<()> {
    let prepare = |_: Tick, _: &u8, _: &Tables, _: &_| ();
    setup.follow(input, Loop { inputs: vec![input], outputs: vec![output], tables: vec![], assets, prepare, process })
}

fn start(setup: Setup<u8>) -> Result<()> {
    setup.start(Schedule::constant(0), |_| ()).map(drop)
}

fn object(setup: &mut Setup<u8>) -> Result<Asset<()>> {
    setup.asset_object("text", 1, Need::Optional, |_| Ok(()))
}

#[test]
fn rejects_wrong_inputs_and_outputs() {
    let domain = Domain::new();
    let mut inputs = setup(&domain);
    inputs.video_input("input", Location::Host, accepts()).unwrap();
    assert!(message(inputs.video_input("input", Location::Host, accepts())).contains("two inputs"));
    assert!(message(inputs.video_input("gpu", Location::Gpu, accepts())).contains("no GPU"));
    assert!(message(inputs.video_output("other", Location::Host, &format())).contains("no flow ID"));
    assert!(message(start(inputs)).contains("belongs to no loop"));
    assert!(message(start(setup(&domain))).contains("has no output"));
}

#[test]
fn rejects_an_input_of_two_loops() {
    let domain = Domain::new();
    let mut setup = setup(&domain);
    let slots = slots(&mut setup);
    try_follow(&mut setup, slots, vec![], InvertOnCpu).unwrap();
    assert!(message(try_follow(&mut setup, slots, vec![], InvertOnCpu)).contains("two loops"));
}

#[test]
fn a_follow_loop_rejects_an_input_with_the_newest_grain() {
    let domain = Domain::new();
    let mut setup = setup(&domain);
    let input = setup.video_input_with("input", Location::Host, accepts(), Select::Latest).unwrap();
    let output = setup.video_output("output", Location::Host, &format()).unwrap();
    let error = message(try_follow(&mut setup, (input, output), vec![], InvertOnCpu));
    assert!(error.contains("must be declared with timeline"), "{error}");
}

#[test]
fn rejects_a_processor_with_other_slots() {
    struct Declared;
    impl Processor<u8, ()> for Declared {
        fn slots(&self) -> Option<Slots> {
            let slot = |name: &str| vec![Slot { name: name.into(), media: MediaKind::Video, location: Location::Host }];
            Some(Slots { inputs: slot("fill"), outputs: slot("output"), tables: vec![], assets: vec![] })
        }

        fn process(&mut self, _: Info<u8, ()>) -> Result<()> {
            Ok(())
        }
    }
    let domain = Domain::new();
    let mut setup = setup(&domain);
    let slots = slots(&mut setup);
    assert!(message(try_follow(&mut setup, slots, vec![], Declared)).contains("the processor has"));
    assert!(message(start(setup)).contains("the input input belongs to no loop"));
}

#[test]
fn rejects_wrong_tables() {
    let domain = Domain::new();
    let mut setup = setup(&domain);
    assert!(message(setup.table::<Rational>("rates", 1, |_| Ok(()))).contains("no default"));
    setup.table::<Offset>("rows", 1, |_| Ok(())).unwrap();
    assert!(message(setup.table::<Offset>("rows", 1, |_| Ok(()))).contains("two tables"));
    assert!(message(start(setup)).contains("the table rows belongs to no loop"));
}

#[test]
fn rejects_wrong_assets() {
    let domain = Domain::new();
    let mut unused = setup(&domain);
    object(&mut unused).unwrap();
    assert!(message(object(&mut unused)).contains("two asset slots"));
    assert!(message(start(unused)).contains("the asset slot text belongs to no loop"));

    let mut twice = setup(&domain);
    let text = object(&mut twice).unwrap();
    let slots = slots(&mut twice);
    let error = message(try_follow(&mut twice, slots, vec![text.id(), text.id()], InvertOnCpu));
    assert!(error.contains("the asset slot text is used twice"));
}
