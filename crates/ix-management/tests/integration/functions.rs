use ix_core::{
    Asset, AssetId, Loop, MediaFunction, Need, Raw, Result, Setup, Table, TableId,
    processor::{Info, Processor},
    video::{Accepts, Location},
};
use ix_proto::InvalidField;
use ix_testing::{
    Invert,
    proto::{
        self,
        native::{ix_testing_config, ix_testing_offset, ix_testing_params, ix_testing_pattern},
    },
};

/// Declares the input `input`, the output `output` and one loop.
fn follow(
    config: &ix_testing_config,
    setup: &mut Setup<ix_testing_params>,
    tables: Vec<TableId>,
    assets: Vec<AssetId>,
    process: impl Processor<ix_testing_params, ()> + 'static,
) -> Result<()> {
    let input = setup.video_input("input", Location::Host, Accepts::Only(config.format))?;
    let output = setup.video_output("output", Location::Host, &config.format)?;
    setup.follow(
        input,
        Loop {
            inputs: vec![input],
            outputs: vec![output],
            tables,
            assets,
            prepare: |_, _: &_, _: &_, _: &_| (),
            process,
        },
    )
}

/// Accepts only an offset below the width of the picture.
pub struct Checked;

impl MediaFunction for Checked {
    const NAME: &str = "testing-checked";
    const VERSION: &str = "0";
    type Config = proto::Config;
    type Params = proto::Params;

    fn check_params(config: &ix_testing_config, params: &ix_testing_params) -> Result<(), InvalidField> {
        if params.offset < config.format.width {
            return Ok(());
        }
        Err(InvalidField::new("offset", "is not below the width"))
    }

    fn setup(config: &ix_testing_config, setup: &mut Setup<ix_testing_params>) -> Result<()> {
        Invert::setup(config, setup)
    }
}

/// Fails in the first tick.
pub struct Failing;

impl Processor<ix_testing_params, ()> for Failing {
    fn process(&mut self, _: Info<ix_testing_params, ()>) -> Result<()> {
        Err(ix_core::Error::Unsupported("test".into()))
    }
}

impl MediaFunction for Failing {
    const NAME: &str = "testing-failing";
    const VERSION: &str = "0";
    type Config = proto::Config;
    type Params = proto::Params;

    fn setup(config: &ix_testing_config, setup: &mut Setup<ix_testing_params>) -> Result<()> {
        follow(config, setup, vec![], vec![], Failing)
    }
}

/// Adds the rows of its table to the bytes of the input.
pub struct Offsets(Table<ix_testing_offset>);

impl Processor<ix_testing_params, ()> for Offsets {
    fn process(&mut self, info: Info<ix_testing_params, ()>) -> Result<()> {
        let rows = info.tables.rows(self.0);
        for offset in 0..info.inputs[0].layout.size() {
            unsafe {
                let byte = *info.inputs[0].planes[0].add(offset);
                *info.outputs[0].planes[0].add(offset) = byte.wrapping_add(rows[offset % rows.len()].value as u8);
            }
        }
        Ok(())
    }
}

impl MediaFunction for Offsets {
    const NAME: &str = "testing-offsets";
    const VERSION: &str = "0";
    type Config = proto::Config;
    type Params = proto::Params;

    fn setup(config: &ix_testing_config, setup: &mut Setup<ix_testing_params>) -> Result<()> {
        let offsets = setup.table::<proto::Offset>("offsets", 4)?;
        follow(config, setup, vec![offsets.id()], vec![], Offsets(offsets))
    }
}

/// Adds the first byte of the asset `pattern` and the length of the asset `text` to the input.
pub struct AddAssets {
    pattern: Asset<Raw<ix_testing_pattern>>,
    text: Asset<String>,
}

impl Processor<ix_testing_params, ()> for AddAssets {
    fn process(&mut self, info: Info<ix_testing_params, ()>) -> Result<()> {
        let pattern = info.assets.get(self.pattern).expect("the pattern is required");
        assert_eq!(pattern.data().len() as u32, pattern.info.width * pattern.info.height);
        let sum = pattern.data()[0] + info.assets.get(self.text).map_or(0, |text| text.len() as u8);
        for offset in 0..info.inputs[0].layout.size() {
            unsafe {
                *info.outputs[0].planes[0].add(offset) = (*info.inputs[0].planes[0].add(offset)).wrapping_add(sum)
            };
        }
        Ok(())
    }
}

pub struct WithAssets;

impl MediaFunction for WithAssets {
    const NAME: &str = "testing-assets";
    const VERSION: &str = "0";
    type Config = proto::Config;
    type Params = proto::Params;

    fn setup(config: &ix_testing_config, setup: &mut Setup<ix_testing_params>) -> Result<()> {
        let pattern = setup.asset::<proto::Pattern>("pattern", Location::Host, 1 << 22, Need::Required, |info| {
            u64::from(info.width) * u64::from(info.height)
        })?;
        let text = setup.asset_object("text", 100, Need::Optional, |data| {
            String::from_utf8(data.into()).map_err(|error| InvalidField::new("text", error.to_string()))
        })?;
        follow(config, setup, vec![], vec![pattern.id(), text.id()], AddAssets { pattern, text })
    }
}
