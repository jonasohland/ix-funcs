//! Tests the checks of the config. `test/run.sh` runs the function with a GPU.

use ix_control::v1::{Instance, OutputFlow, Result as Applied, result::Outcome};
use ix_function_testing::{FunctionTest, scheduled_params, to_any};
use ix_proto::{
    ToNative,
    v1::{Pixel, Rational, VideoFormat},
};
use ix_testing::Domain;

use crate::{
    JpegXsDecoder, max_size,
    proto::{Config, Params},
};

const OUTPUT: &str = "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1f02";

fn config(width: u32, height: u32) -> Config {
    let format = VideoFormat {
        pixel: Some(Pixel::V210.into()),
        width: Some(width),
        height: Some(height),
        rate: Some(Rational { numerator: Some(50), denominator: Some(1) }),
        ..VideoFormat::default()
    };
    Config { format: Some(format), max_bits_per_pixel: None }
}

async fn apply(config: &Config) -> Applied {
    let domain = Domain::new();
    let mut test = FunctionTest::start::<JpegXsDecoder>(&domain).await;
    let instance = Instance {
        name: "decoder".into(),
        outputs: vec![OutputFlow { output: "output".into(), flow_id: OUTPUT.into() }],
        config: Some(to_any(config)),
        connections: vec![],
        schedule: vec![scheduled_params(0, &Params {})],
        assets: vec![],
        deadline_offset: 0,
    };
    test.apply(1, instance).await
}

#[test]
fn calculates_the_maximum_size_of_a_codestream() {
    let size = |config: Config| max_size(&config.to_native().unwrap());
    assert_eq!(size(config(1920, 1080)), 1920 * 1080 / 2);
    assert_eq!(size(Config { max_bits_per_pixel: Some(1.5), ..config(3840, 2160) }), 3840 * 2160 * 3 / 16);
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_wrong_configs() {
    let alpha = |config: Config| {
        let format = config.format.map(|format| VideoFormat { pixel: Some(Pixel::V210a.into()), ..format });
        Config { format, ..config }
    };
    for (config, path) in [
        (config(1919, 1080), "config.format.width: "),
        (alpha(config(1920, 1080)), "config.format.pixel: "),
        (Config { max_bits_per_pixel: Some(0.5), ..config(1920, 1080) }, "config.max_bits_per_pixel: "),
        (Config { max_bits_per_pixel: Some(37.0), ..config(1920, 1080) }, "config.max_bits_per_pixel: "),
    ] {
        let result = apply(&config).await;
        assert_eq!(result.outcome(), Outcome::Rejected);
        assert!(result.error.starts_with(path), "{result:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn needs_a_gpu() {
    let result = apply(&config(1920, 1080)).await;
    assert_eq!(result.outcome(), Outcome::Failed);
    assert!(result.error.contains("the instance has no GPU"), "{result:?}");
}
