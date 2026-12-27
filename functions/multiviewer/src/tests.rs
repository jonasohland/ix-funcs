//! `test/run.sh` runs the function with a GPU, and `processor/test` tests the layout.

use ix_control::v1::{Bundle, File, Instance, OutputFlow, result::Outcome};
use ix_core::{MediaFunction, video::VideoLayout};
use ix_function_testing::{FunctionTest, scheduled_params, to_any};
use ix_proto::{ToNative, v1::VideoFormat};
use ix_testing::{
    Domain,
    font::{Rect as GlyphRect, font},
    format,
};
use prost::Message;

use crate::{
    Multiviewer, background_size, is_used, load_font,
    proto::{Background, Border, Config, LabelStyle, Params, Rect, Size, Source, Tally, Tile},
};

fn config() -> Config {
    Config {
        format: Some(format()),
        max_input: Some(Size { width: Some(3840), height: Some(2160) }),
        font_sizes: vec![16, 32],
    }
}

fn tile(input: u32) -> Tile {
    Tile { input: Some(input), ..Tile::default() }
}

fn params(tiles: Vec<Tile>) -> Params {
    Params { tiles, ..Params::default() }
}

fn check_config(config: &Config) -> Result<(), String> {
    let config = config.to_native().map_err(|error| error.to_string())?;
    Multiviewer::check(&config).map_err(|error| error.to_string())
}

fn check_tile(tile: Tile) -> Result<(), String> {
    let params = params(vec![Tile { input: Some(1), ..Tile::default() }, tile]);
    let params = params.to_native().map_err(|error| error.to_string())?;
    Multiviewer::check_params(&config().to_native().unwrap(), &params).map_err(|error| error.to_string())
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Option<Rect> {
    Some(Rect { x: Some(x), y: Some(y), width: Some(width), height: Some(height) })
}

#[test]
fn checks_the_config() {
    let error = |config: Config| check_config(&config).unwrap_err();
    assert_eq!(check_config(&config()), Ok(()));
    let odd = VideoFormat { width: Some(97), ..format() };
    assert_eq!(error(Config { format: Some(odd), ..config() }), "format.width: is not even");
    assert_eq!(error(Config { font_sizes: vec![], ..config() }), "font_sizes: is empty");
    assert!(error(Config { font_sizes: vec![16; 9], ..config() }).starts_with("font_sizes"));
    assert!(error(Config { max_input: None, ..config() }).starts_with("max_input"));
}

#[test]
fn checks_the_tiles() {
    let error = |tile| check_tile(tile).unwrap_err();
    assert_eq!(check_tile(tile(16)), Ok(()));
    // The sum of these floats is above 1.
    let corner = rect(0.7, 0.7, 0.3, 0.3);
    assert_eq!(check_tile(Tile { area: corner, crop: corner, ..tile(1) }), Ok(()));

    let outside = "the rectangle is not inside of the picture";
    let wide = Tile { area: rect(0.5, 0.0, 0.51, 1.0), ..tile(1) };
    assert_eq!(error(wide), format!("tiles[1].area.width: {outside}"));
    let high = Tile { crop: rect(0.0, 0.1, 1.0, 1.0), ..tile(1) };
    assert_eq!(error(high), format!("tiles[1].crop.height: {outside}"));
    let border = Border { thickness: Some(3), color: None };
    assert_eq!(error(Tile { border: Some(border), ..tile(1) }), "tiles[1].border.thickness: is not even");
    let label = LabelStyle { size_index: Some(2), ..LabelStyle::default() };
    assert_eq!(error(Tile { label: Some(label), ..tile(1) }), "tiles[1].label.size_index: the config has 2 font sizes");
    assert!(error(tile(0)).starts_with("tiles[1].input"));
    assert!(error(tile(17)).starts_with("tiles[1].input"));
    assert_eq!(error(Tile::default()), "tiles[1].input: is missing");
}

#[test]
fn accepts_the_largest_values() {
    let largest = VideoFormat { width: Some(16384), height: Some(16384), ..format() };
    let size = Size { width: Some(16384), height: Some(16384) };
    let config = Config { format: Some(largest), max_input: Some(size), font_sizes: vec![512; 8] };
    assert_eq!(check_config(&config), Ok(()));

    let smallest = rect(127.0 / 128.0, 127.0 / 128.0, 1.0 / 128.0, 1.0 / 128.0);
    let tile = Tile {
        area: smallest,
        crop: smallest,
        border: Some(Border { thickness: Some(256), color: None }),
        label: Some(LabelStyle { size_index: Some(7), ..LabelStyle::default() }),
        ..tile(16)
    };
    let params = Params { signal_timeout_ms: Some(60_000), ..params(vec![tile; 16]) };
    let (config, native) = (config.to_native().unwrap(), params.to_native().unwrap());
    assert_eq!(Multiviewer::check_params(&config, &native).map_err(|error| error.to_string()), Ok(()));
    assert!(Params { tiles: vec![tile; 17], ..params }.to_native().is_err());
}

#[test]
fn only_the_inputs_of_the_tiles_are_used() {
    let used = |tiles| {
        let params = params(tiles).to_native().unwrap();
        (0..=17).filter(|number| is_used(*number, &params)).collect::<Vec<_>>()
    };
    assert!(used(vec![]).is_empty());
    assert_eq!(used(vec![tile(16), tile(1), tile(16)]), [1, 16]);
    assert_eq!(used((1..=16).map(tile).collect()), (1..=16).collect::<Vec<_>>());
}

#[test]
fn a_row_has_defaults_and_a_limited_label() {
    let row = |source: Source| source.to_native().map_err(|error| error.path);
    let default = row(Source::default()).unwrap();
    assert_eq!((ix_proto::text(&default.label), default.tally, default.alarm), ("", Tally::Off as u32, false));
    let label = |length| Source { label: Some("a".repeat(length)), ..Source::default() };
    assert_eq!(ix_proto::text(&row(label(127)).unwrap().label).len(), 127);
    assert_eq!(row(label(128)).err(), Some("label".into()));
    assert_eq!(row(Source { tally: Some(0), ..Source::default() }).err(), Some("tally".into()));
}

#[test]
fn the_background_has_the_size_of_the_output() {
    let output = VideoLayout::new(&format().to_native().unwrap()).unwrap();
    let size = |width, height| {
        let background = Background { width: Some(width), height: Some(height) }.to_native().unwrap();
        background_size(&background, &output).map_err(|error| error.to_string())
    };
    assert_eq!(size(output.width, output.height), Ok(output.size() as u64));
    // The lines have the same number of bytes.
    let narrow = format!("width: {} is different from the output with {}", output.width - 1, output.width);
    assert_eq!(size(output.width - 1, output.height), Err(narrow));
    assert!(size(output.width, output.height + 1).unwrap_err().starts_with("height: "));
}

#[test]
fn converts_the_fonts_of_a_bundle() {
    let glyph = GlyphRect { advance: 8, left: 1, bottom: 0, width: 6, height: 10 };
    let bundle = |fonts: Vec<Vec<u8>>| {
        let files = fonts.into_iter().map(|data| File { path: "font.ttf".into(), data }).collect();
        Bundle { files }.encode_to_vec()
    };
    let atlas = load_font(&bundle(vec![font(&[('a', glyph)])]), &[16, 32]).unwrap();
    assert_eq!((atlas.info.size_count, atlas.info.character_count), (2, 1));

    let error = |data: &[u8], size| load_font(data, &[size]).err().unwrap().path;
    assert_eq!(error(&[0xff], 16), "data");
    assert_eq!(error(&bundle(vec![]), 16), "files");
    assert_eq!(error(&bundle(vec![font(&[('a', glyph)]), b"text".to_vec()]), 16), "files[1].data");
}

fn instance(config: &Config, params: &Params) -> Instance {
    Instance {
        name: "multiviewer".into(),
        outputs: vec![OutputFlow { output: "output".into(), flow_id: "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1f01".into() }],
        config: Some(to_any(config)),
        schedule: vec![scheduled_params(0, params)],
        ..Instance::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_wrong_values_and_needs_a_gpu() {
    let domain = Domain::new();
    let mut test = FunctionTest::start::<Multiviewer>(&domain).await;
    let wrong = Config { font_sizes: vec![], ..config() };
    let result = test.apply(1, instance(&wrong, &Params::default())).await;
    assert_eq!((result.outcome(), &*result.error), (Outcome::Rejected, "config.font_sizes: is empty"));

    let wrong = Tile { area: rect(0.5, 0.0, 1.0, 1.0), ..tile(1) };
    let result = test.apply(2, instance(&config(), &params(vec![wrong]))).await;
    assert_eq!(result.outcome(), Outcome::Rejected);
    assert!(result.error.starts_with("schedule[0].params.tiles[0].area.width: "), "{}", result.error);

    let result = test.apply(3, instance(&config(), &params(vec![tile(1)]))).await;
    assert_eq!(result.outcome(), Outcome::Failed);
    assert!(result.error.contains("the instance has no GPU"), "{}", result.error);
}
