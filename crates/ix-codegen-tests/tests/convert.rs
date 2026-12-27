use std::ffi::CStr;

use ix_codegen_tests::multiviewer::{
    Layout, LevelMeter, Limits, Overlay, Rect, Tile,
    level_meter::{Ballistics, ColorZone},
    native, overlay,
};
use ix_proto::{
    ToNative,
    v1::{Pixel, Rational, VideoFormat},
};
use prost::Message;

fn layout() -> Layout {
    let meter = LevelMeter {
        audio_input: Some(3),
        channels: vec![0, 1],
        ballistics: Some(Ballistics::Ppm.into()),
        zones: vec![ColorZone { level: Some(-18.0), color: Some(0x00ff_0000) }],
    };
    let area = Rect { x: Some(0.9), width: Some(0.05), ..Rect::default() };
    Layout {
        tiles: vec![
            Tile { input: Some(0), ..Tile::default() },
            Tile {
                input: Some(7),
                opacity: Some(0.5),
                overlays: vec![
                    Overlay { area: Some(area), kind: Some(overlay::Kind::Meter(meter)) },
                    Overlay { area: None, kind: Some(overlay::Kind::Label("CAM 7 ä".into())) },
                    Overlay { area: None, kind: Some(overlay::Kind::ClockOffset(-10)) },
                ],
                ..Tile::default()
            },
        ],
        format: Some(VideoFormat {
            pixel: Some(Pixel::V210.into()),
            width: Some(1920),
            height: Some(1080),
            rate: Some(Rational { numerator: Some(50), denominator: None }),
            ..VideoFormat::default()
        }),
        tag: Some(vec![1, 2, 3]),
        ..Layout::default()
    }
}

/// The error after a change of the valid layout.
fn error(change: impl FnOnce(&mut Layout)) -> String {
    let mut layout = layout();
    change(&mut layout);
    layout.to_native().err().expect("the layout is invalid").to_string()
}

fn meter(layout: &mut Layout) -> &mut LevelMeter {
    match &mut layout.tiles[1].overlays[0].kind {
        Some(overlay::Kind::Meter(meter)) => meter,
        _ => unreachable!(),
    }
}

#[test]
fn converts_a_decoded_message() {
    // Encoded and decoded, as with gRPC.
    let layout = Layout::decode(layout().encode_to_vec().as_slice()).unwrap();
    let native = layout.to_native().unwrap();

    assert_eq!(native.format.pixel, ix_proto::v1::native::IX_PIXEL_V210);
    assert_eq!((native.format.width, native.format.rate.numerator, native.format.rate.denominator), (1920, 50, 1));
    assert_eq!(native.format.range, ix_proto::v1::native::IX_RANGE_NARROW);
    assert_eq!((native.tag_count, native.tag), (3, [1, 2, 3, 0]));
}

#[test]
fn converts_repeated_messages() {
    let native = layout().to_native().unwrap();
    assert_eq!(native.tiles_count, 2);
    let [first, second] = [native.tiles[0], native.tiles[1]];
    assert_eq!((first.input, first.opacity, first.overlays_count), (0, 1.0, 0));
    assert_eq!((first.area.x, first.area.width), (0.0, 1.0));
    assert_eq!((second.input, second.opacity, second.overlays_count), (7, 0.5, 3));
}

#[test]
fn converts_the_fields_of_a_oneof() {
    let [meter, label, clock, _] = layout().to_native().unwrap().tiles[1].overlays;
    assert_eq!((meter.area.x, meter.area.width, meter.area.height), (0.9, 0.05, 1.0));
    assert_eq!(meter.kind, native::IX_MULTIVIEWER_OVERLAY_KIND_METER);
    let meter = unsafe { meter.__bindgen_anon_1.meter };
    assert_eq!((meter.audio_input, meter.channels_count, &meter.channels[..3]), (3, 2, &[0, 1, 0][..]));
    assert_eq!(meter.ballistics, native::IX_MULTIVIEWER_LEVEL_METER_BALLISTICS_PPM);
    assert_eq!((meter.zones_count, meter.zones[0].level, meter.zones[0].color), (1, -18.0, 0x00ff_0000));

    assert_eq!(label.kind, native::IX_MULTIVIEWER_OVERLAY_KIND_LABEL);
    let text = unsafe { CStr::from_ptr(label.__bindgen_anon_1.label.as_ptr()) };
    assert_eq!(text.to_str().unwrap(), "CAM 7 ä");
    assert_eq!(clock.kind, native::IX_MULTIVIEWER_OVERLAY_KIND_CLOCK_OFFSET);
    assert_eq!(unsafe { clock.__bindgen_anon_1.clock_offset }, -10);
}

#[test]
fn uses_the_default_of_an_enum() {
    let mut layout = layout();
    meter(&mut layout).ballistics = None;
    let overlay = layout.to_native().unwrap().tiles[1].overlays[0];
    let ballistics = unsafe { overlay.__bindgen_anon_1.meter.ballistics };
    assert_eq!(ballistics, native::IX_MULTIVIEWER_LEVEL_METER_BALLISTICS_VU);
}

#[test]
fn uses_the_default_of_a_string() {
    let text = |array: &[std::ffi::c_char]| unsafe { CStr::from_ptr(array.as_ptr()) }.to_str().unwrap().to_owned();
    let native = layout().to_native().unwrap();
    assert_eq!((text(&native.title), text(&native.subtitle)), ("\"A\" \\ ä".into(), "".into()));
    let native = Layout { title: Some("".into()), subtitle: Some("b".into()), ..layout() }.to_native().unwrap();
    assert_eq!((text(&native.title), text(&native.subtitle)), ("".into(), "b".into()));
}

#[test]
fn reports_the_path_of_an_invalid_field() {
    assert_eq!(error(|layout| layout.tiles[1].input = None), "tiles[1].input: is missing");
    assert_eq!(error(|layout| layout.tiles[1].input = Some(16)), "tiles[1].input: 16 is above the maximum 15");
    assert_eq!(error(|layout| layout.tiles[0].opacity = Some(-0.5)), "tiles[0].opacity: -0.5 is below the minimum 0");
    assert_eq!(
        error(|layout| layout.tiles[0].opacity = Some(f32::NAN)),
        "tiles[0].opacity: NaN is not a finite number"
    );
    assert_eq!(
        error(|layout| meter(layout).channels[1] = 64),
        "tiles[1].overlays[0].meter.channels[1]: 64 is above the maximum 63"
    );
    assert_eq!(
        error(|layout| meter(layout).ballistics = Some(2)),
        "tiles[1].overlays[0].meter.ballistics: 2 is not a value of the enum"
    );
    assert_eq!(
        error(|layout| meter(layout).ballistics = Some(0)),
        "tiles[1].overlays[0].meter.ballistics: 0 is not a value of the enum"
    );
    assert_eq!(
        error(|layout| layout.tiles[1].overlays[1].kind = Some(overlay::Kind::Label("123456789".into()))),
        "tiles[1].overlays[1].label: has 9 bytes, the maximum is 8"
    );
    assert_eq!(
        error(|layout| layout.tiles[1].overlays[1].kind = Some(overlay::Kind::Label("a\0b".into()))),
        "tiles[1].overlays[1].label: contains a 0 character"
    );
    assert_eq!(error(|layout| layout.tiles[1].overlays[2].kind = None), "tiles[1].overlays[2].kind: is missing");
    assert_eq!(
        error(|layout| layout.tiles = vec![layout.tiles[0].clone(); 17]),
        "tiles: has 17 elements, the maximum is 16"
    );
    assert_eq!(error(|layout| layout.tag = Some(vec![0; 5])), "tag: has 5 elements, the maximum is 4");
}

#[test]
fn a_missing_message_is_an_error_if_a_field_has_no_default() {
    assert_eq!(error(|layout| layout.format = None), "format.pixel: is missing");
}

#[test]
fn accepts_the_limits_of_a_float() {
    let convert =
        |value| Limits { single_value: value, double_value: None }.to_native().map(|native| native.single_value);
    assert_eq!(convert(None).unwrap(), 0.01);
    assert_eq!(convert(Some(0.01)).unwrap(), 0.01);
    assert_eq!(convert(Some(0.1)).unwrap(), 0.1);

    let error = |value| convert(Some(value)).unwrap_err().to_string();
    let (below, above) = (0.01_f32.next_down(), 0.1_f32.next_up());
    assert_eq!(error(below), format!("single_value: {below} is below the minimum 0.01"));
    assert_eq!(error(above), format!("single_value: {above} is above the maximum 0.1"));
    assert_eq!(error(f32::INFINITY), "single_value: inf is not a finite number");
    assert_eq!(error(f32::NAN), "single_value: NaN is not a finite number");
}

#[test]
fn compares_a_double_with_the_exact_limits() {
    let convert = |value| {
        Limits { single_value: Some(0.05), double_value: Some(value) }.to_native().map(|native| native.double_value)
    };
    assert_eq!(convert(0.01).unwrap(), 0.01);
    assert_eq!(convert(0.1).unwrap(), 0.1);
    for value in [0.01_f64.next_down(), 0.01_f32.into(), 0.1_f64.next_up(), 0.1_f32.into()] {
        assert!(convert(value).is_err(), "{value}");
    }
}
