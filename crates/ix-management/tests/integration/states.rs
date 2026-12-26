use ix_control::v1::{Asset, Instance, input_status::State, result::Outcome};
use ix_function_testing::to_any;
use ix_proto::v1::{Colorspace, Range, VideoFormat};
use ix_testing::{Domain, Invert, format, proto, read, write};
use mock_control_plane::state_from_json;

use crate::{
    common::{INPUT, OTHER, OUTPUT, apply, expect_applied, expect_input, instance, params, start, text},
    functions::Checked,
};

#[tokio::test(flavor = "multi_thread")]
async fn applies_the_differences_between_states() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let mut other = domain.create_flow(OTHER);
    let (_control_plane, function, mut session) = start::<Invert>(&domain).await;
    assert_eq!((&*session.registration.identity, &*session.registration.function), ("test-0", "testing-invert"));
    assert!(!session.registration.process_id.is_empty());

    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Connected).await;
    write(&mut input, 1000, 1);
    let mut output = domain.open_flow(OUTPUT);
    assert_eq!(read(&mut output, 1000), Some(!1));

    // Other parameters, with a change at the time of the grain 1002.
    let mut desired = instance();
    desired.schedule = vec![params(0, 5), params(1002 * 20_000_000, 7)];
    expect_applied(&mut session, 2, desired.clone()).await;
    for (index, expected) in [(1001, 4), (1002, 6)] {
        write(&mut input, index, 0);
        assert_eq!(read(&mut output, index), Some(expected));
    }

    // Another flow.
    desired.connections[0].flow_id = OTHER.into();
    expect_applied(&mut session, 3, desired.clone()).await;
    expect_input(&mut session, OTHER, State::Connected).await;
    write(&mut other, 1003, 1);
    assert_eq!(read(&mut output, 1003), Some((!1_u8).wrapping_add(7)));

    // Another name creates a new instance with a new output flow. MXL opens it only after the reader
    // of the old one is released.
    drop(output);
    desired.name = "renamed".into();
    let result = apply(&mut session, 4, desired).await;
    assert_eq!((result.outcome(), &*result.instance), (Outcome::Applied, "renamed"));
    expect_input(&mut session, OTHER, State::Connected).await;
    write(&mut other, 1004, 2);
    let mut output = domain.open_flow(OUTPUT);
    assert_eq!(read(&mut output, 1004), Some((!2_u8).wrapping_add(7)));

    let result = apply(&mut session, 5, None).await;
    assert_eq!((result.outcome(), &*result.instance), (Outcome::Applied, ""));
    drop(output);
    assert!(domain.mxl.flow_definition(OUTPUT).is_err());
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn keeps_its_instance_if_a_state_is_rejected() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let (_control_plane, function, mut session) = start::<Invert>(&domain).await;
    expect_applied(&mut session, 1, instance()).await;
    expect_input(&mut session, INPUT, State::Connected).await;

    type Change = fn(&mut Instance);
    let changes: [(&str, Change); 14] = [
        ("schedule[1].params.offset: 256 is above", |i| i.schedule.push(params(1, 256))),
        ("schedule: the schedule is empty", |i| i.schedule.clear()),
        ("schedule: the times", |i| i.schedule.push(params(0, 1))),
        ("config.format.pixel: is missing", |i| i.config = Some(to_any(&proto::Config { format: None }))),
        ("config.format.range: FULLPROTECT is not allowed", |i| {
            let format = VideoFormat {
                colorspace: Some(Colorspace::Bt2100.into()),
                range: Some(Range::Fullprotect.into()),
                ..format()
            };
            i.config = Some(to_any(&proto::Config { format: Some(format) }));
        }),
        ("config: is missing", |i| i.config = None),
        ("config: ", |i| i.config = Some(to_any(&proto::Params { offset: None }))),
        ("connections[0].input: the function has no input", |i| i.connections[0].input = "x".into()),
        ("connections[1].input: input is used twice", |i| i.connections.push(i.connections[0].clone())),
        ("name: is missing", |i| i.name.clear()),
        ("assets[0].slot: the function has no asset slot x", |i| {
            i.assets.push(Asset { slot: "x".into(), ..text("x") });
        }),
        ("assets[1].slot: text is used twice", |i| i.assets = vec![text("a"), text("b")]),
        ("assets[0].sha256: has 3 bytes instead of 32", |i| {
            i.assets.push(Asset { sha256: vec![1, 2, 3], ..text("a") });
        }),
        ("assets[0].size: is 0", |i| i.assets.push(text(""))),
    ];
    for (revision, (error, change)) in (2..).zip(changes) {
        let mut desired = instance();
        change(&mut desired);
        let result = apply(&mut session, revision, desired).await;
        assert_eq!((result.outcome(), &*result.instance), (Outcome::Rejected, "invert"));
        assert!(result.error.starts_with(error), "{}", result.error);
    }

    write(&mut input, 1000, 1);
    assert_eq!(read(&mut domain.open_flow(OUTPUT), 1000), Some(!1));

    // The missing output is found when the instance is created.
    let mut desired = instance();
    desired.outputs[0].output = "x".into();
    let result = apply(&mut session, 20, desired).await;
    assert_eq!((result.outcome(), &*result.instance), (Outcome::Failed, ""));
    expect_applied(&mut session, 21, instance()).await;
    function.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn checks_all_parameter_sets_of_a_state() {
    let domain = Domain::new();
    let mut input = domain.create_flow(INPUT);
    let (_control_plane, function, mut session) = start::<Checked>(&domain).await;
    let mut desired = instance();
    desired.schedule = vec![params(0, 95)];
    expect_applied(&mut session, 1, desired.clone()).await;
    expect_input(&mut session, INPUT, State::Connected).await;

    desired.schedule = vec![params(0, 1), params(1, 96)];
    let result = apply(&mut session, 2, desired).await;
    assert_eq!((result.outcome(), &*result.instance), (Outcome::Rejected, "invert"));
    assert_eq!(result.error, "schedule[1].params.offset: is not below the width");

    write(&mut input, 1000, 0);
    assert_eq!(read(&mut domain.open_flow(OUTPUT), 1000), Some(255_u8.wrapping_add(95)));
    function.stop().await;
}

#[test]
fn a_state_can_be_written_as_json() {
    let json = format!(
        r#"{{
            "revision": 1,
            "instance": {{
                "name": "invert",
                "outputs": [{{"output": "output", "flowId": "{OUTPUT}"}}],
                "config": {{
                    "@type": "type.googleapis.com/ix.testing.v1.Config",
                    "format": {{
                        "pixel": "PIXEL_V210", "width": 96, "height": 48, "rate": {{"numerator": 50, "denominator": 1}}
                    }}
                }},
                "connections": [{{"input": "input", "flowId": "{INPUT}"}}],
                "schedule": [{{"params": {{"@type": "type.googleapis.com/ix.testing.v1.Params", "offset": 3}}}}]
            }}
        }}"#
    );
    let state = state_from_json(&json).unwrap();
    let instance = state.instance.unwrap();
    let config: proto::Config = instance.config.unwrap().to_msg().unwrap();
    assert_eq!(config, proto::Config { format: Some(format()) });
    let params: proto::Params = instance.schedule[0].params.as_ref().unwrap().to_msg().unwrap();
    assert_eq!(params.offset, Some(3));
    assert!(state_from_json(r#"{"unknown": 1}"#).is_err());
}
