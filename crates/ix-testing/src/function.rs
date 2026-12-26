use ix_core::{
    AssetId, Loop, MediaFunction, Result, Setup, TableId,
    processor::{Info, Processor},
    video::{Accepts, Location, VideoFormat, check_format},
};
use ix_proto::InvalidField;

use crate::proto::{
    self,
    native::{ix_testing_config, ix_testing_params},
};

/// Declares the input `input` and the output `output`, both on the host, and one loop.
pub fn follow<Params: Clone + Send + 'static>(
    setup: &mut Setup<Params>,
    format: &VideoFormat,
    tables: Vec<TableId>,
    assets: Vec<AssetId>,
    process: impl Processor<Params, ()> + 'static,
) -> Result<()> {
    let input = setup.video_input("input", Location::Host, Accepts::Only(*format))?;
    let output = setup.video_output("output", Location::Host, format)?;
    let prepare = |_, _: &_, _: &_, _: &_| ();
    setup.follow(input, Loop { inputs: vec![input], outputs: vec![output], tables, assets, prepare, process })
}

/// Calculates each byte of the output from its offset and the byte of the input.
pub fn map_bytes<Params, Values>(info: &Info<Params, Values>, map: impl Fn(usize, u8) -> u8) {
    let ([input], [output]) = (info.inputs, &*info.outputs) else { panic!("the loop has one input and one output") };
    let (input, output) = (input.video(), output.video());
    for offset in 0..input.layout.size() {
        unsafe { *output.planes[0].add(offset) = map(offset, *input.planes[0].add(offset)) };
    }
}

/// A media function that inverts each byte and adds the parameter `offset`. It has the input
/// `input` and the output `output`, both on the host.
pub struct Invert;

impl Processor<ix_testing_params, ()> for Invert {
    fn process(&mut self, info: Info<ix_testing_params, ()>) -> Result<()> {
        map_bytes(&info, |_, byte| (!byte).wrapping_add(info.params.offset as u8));
        Ok(())
    }
}

impl MediaFunction for Invert {
    const NAME: &str = "testing-invert";
    const VERSION: &str = env!("CARGO_PKG_VERSION");
    type Config = proto::Config;
    type Params = proto::Params;

    fn check(config: &ix_testing_config) -> Result<(), InvalidField> {
        check_format(&config.format, "format")
    }

    fn setup(config: &ix_testing_config, setup: &mut Setup<ix_testing_params>) -> Result<()> {
        follow(setup, &config.format, vec![], vec![], Self)
    }
}
