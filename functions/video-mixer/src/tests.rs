//! `test/run.sh` runs the function with a GPU.

use ix_control::v1::{Instance, OutputFlow, result::Outcome};
use ix_function_testing::{FunctionTest, scheduled_params, to_any};
use ix_proto::{ToNative, v1::VideoFormat};
use ix_testing::{Domain, format};

use crate::{
    VideoMixer, is_needed,
    proto::{Config, Input, Params, Transition, TransitionKind},
    values_at,
};

const START: u64 = 1_000_000_000_000;
const MILLISECOND: u64 = 1_000_000;

fn mix(from: Input, to: Input, duration_ms: u32) -> Params {
    let transition = Transition {
        from: Some(from.into()),
        start: Some(START),
        duration_ms: Some(duration_ms),
        kind: Some(TransitionKind::Mix.into()),
    };
    Params { program: Some(to.into()), preview: Some(Input::A.into()), transition: Some(transition) }
}

/// The positions of both inputs and the amount.
fn values(params: &Params, time: u64) -> (u32, u32, u32) {
    let values = values_at(time, &params.to_native().unwrap());
    (values.from, values.to, values.amount)
}

#[test]
fn a_transition_is_calculated_from_the_time() {
    let params = mix(Input::B, Input::C, 500);
    let at = |milliseconds: u64| values(&params, START + milliseconds * MILLISECOND);
    assert_eq!(values(&params, 0), (1, 1, 0));
    assert_eq!(at(0), (1, 1, 0));
    assert_eq!(at(20), (1, 2, 655));
    assert_eq!(at(250), (1, 2, 8192));
    assert_eq!(at(480), (1, 2, 15729));
    assert_eq!(at(500), (2, 2, 0));
    assert_eq!(values(&params, u64::MAX), (2, 2, 0));
}

#[test]
fn the_longest_transition_is_calculated_without_an_overflow() {
    let params = mix(Input::B, Input::C, 60_000);
    assert_eq!(values(&params, START + 30_000 * MILLISECOND), (1, 2, 8192));
}

#[test]
fn there_is_no_transition_by_default() {
    assert_eq!(values(&Params::default(), START), (0, 0, 0));
    assert_eq!(values(&Params { program: Some(Input::D.into()), ..Params::default() }, START), (3, 3, 0));
    assert_eq!(values(&mix(Input::B, Input::C, 0), 0), (2, 2, 0));
}

#[test]
fn the_preview_does_not_depend_on_the_transition() {
    let params = Params { preview: Some(Input::D.into()), ..mix(Input::B, Input::C, 500) }.to_native().unwrap();
    for time in [0, START + 250 * MILLISECOND, u64::MAX] {
        assert_eq!(values_at(time, &params).preview, 3);
    }
    assert_eq!(values_at(START, &Params::default().to_native().unwrap()).preview, 1);
}

#[test]
fn only_the_inputs_on_the_outputs_are_needed() {
    let params = mix(Input::B, Input::C, 500).to_native().unwrap();
    let needed = |time| {
        let values = values_at(time, &params);
        [0, 1, 2, 3].map(|input| is_needed(input, &values))
    };
    assert_eq!(needed(START), [true, true, false, false]);
    assert_eq!(needed(START + 250 * MILLISECOND), [true, true, true, false]);
    assert_eq!(needed(START + 500 * MILLISECOND), [true, false, true, false]);
}

fn instance(format: VideoFormat, params: &Params) -> Instance {
    let output = |name: &str, id: &str| OutputFlow { output: name.into(), flow_id: id.into() };
    Instance {
        name: "mixer".into(),
        outputs: vec![
            output("program", "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1e01"),
            output("preview", "5b1d4b6e-0f2c-4a4f-9a51-0c6a4e0d1e02"),
        ],
        config: Some(to_any(&Config { format: Some(format), max_repeats: None })),
        schedule: vec![scheduled_params(0, params)],
        ..Instance::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_wrong_values_and_needs_a_gpu() {
    let domain = Domain::new();
    let mut test = FunctionTest::start::<VideoMixer>(&domain).await;
    let result = test.apply(1, instance(VideoFormat { width: Some(97), ..format() }, &Params::default())).await;
    assert_eq!((result.outcome(), &*result.error), (Outcome::Rejected, "config.format.width: is not even"));

    let result = test.apply(2, instance(format(), &mix(Input::A, Input::B, 60_001))).await;
    assert_eq!(result.outcome(), Outcome::Rejected);
    assert!(result.error.starts_with("schedule[0].params.transition.duration_ms"), "{}", result.error);

    let late = Instance { deadline_offset: 2_000_000_000, ..instance(format(), &Params::default()) };
    let result = test.apply(3, late).await;
    assert_eq!(result.outcome(), Outcome::Rejected);
    assert!(result.error.starts_with("deadline_offset"), "{}", result.error);

    let result = test.apply(4, instance(format(), &Params::default())).await;
    assert_eq!(result.outcome(), Outcome::Failed);
    assert!(result.error.contains("the instance has no GPU"), "{}", result.error);
}
