use std::{error::Error, time::Duration};

use ix_control::v1::DesiredState;
use prost_reflect::{DescriptorPool, DynamicMessage};
use serde_json::Value;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// A state that is sent some time after the start.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub after: Duration,
    pub state: DesiredState,
}

/// Reads a state from the JSON format of protobuf. The config and the parameters have their type
/// in the field `@type`, for example `type.googleapis.com/ix.video_invert.v1.Config`.
pub fn state_from_json(json: &str) -> Result<DesiredState> {
    state_from_value(serde_json::from_str(json)?)
}

/// Reads one state, or a list of steps such as `{"after": 1.5, "state": {...}}`. `after` is the time
/// in seconds after the start, in ascending order.
///
/// The time of a schedule entry can also be relative to the start, for example `"time": "+2.5"`. The same
/// applies to each text in its parameters that is a `+` and a number, such as the start of a transition.
/// `start` is the TAI time of the start in nanoseconds.
pub fn steps_from_json(json: &str, start: u64) -> Result<Vec<Step>> {
    let steps = match serde_json::from_str(json)? {
        Value::Array(steps) => steps.into_iter().map(|step| read_step(step, start)).collect::<Result<Vec<_>>>()?,
        state => vec![Step { after: Duration::ZERO, state: read_state(state, start)? }],
    };
    if steps.is_empty() || !steps.is_sorted_by_key(|step| step.after) {
        return Err("the steps are empty or not in ascending order".into());
    }
    Ok(steps)
}

fn read_step(mut step: Value, start: u64) -> Result<Step> {
    let after = step["after"].as_f64().ok_or("a step has no number `after`")?;
    let state = step.get_mut("state").ok_or("a step has no `state`")?.take();
    Ok(Step { after: Duration::try_from_secs_f64(after)?, state: read_state(state, start)? })
}

fn read_state(mut state: Value, start: u64) -> Result<DesiredState> {
    let schedule = state.pointer_mut("/instance/schedule").and_then(Value::as_array_mut);
    for entry in schedule.into_iter().flatten() {
        if let Some(time) = entry.get_mut("time")
            && let Some(seconds) = time.as_str().and_then(|time| time.strip_prefix('+'))
        {
            *time = absolute_time(seconds.parse()?, start)?.into();
        }
        if let Some(params) = entry.get_mut("params") {
            replace_relative_times(params, start)?;
        }
    }
    state_from_value(state)
}

fn absolute_time(seconds: f64, start: u64) -> Result<u64> {
    Ok(start + Duration::try_from_secs_f64(seconds)?.as_nanos() as u64)
}

fn replace_relative_times(value: &mut Value, start: u64) -> Result<()> {
    match value {
        Value::Object(fields) => fields.values_mut().try_for_each(|field| replace_relative_times(field, start)),
        Value::Array(values) => values.iter_mut().try_for_each(|value| replace_relative_times(value, start)),
        Value::String(text) => {
            if let Some(Ok(seconds)) = text.strip_prefix('+').map(str::parse) {
                *value = absolute_time(seconds, start)?.into();
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn state_from_value(state: Value) -> Result<DesiredState> {
    let pool = DescriptorPool::decode(include_bytes!(concat!(env!("OUT_DIR"), "/descriptors.bin")).as_slice())?;
    let descriptor = pool.get_message_by_name("ix.control.v1.DesiredState").expect("the definitions have the state");
    Ok(DynamicMessage::deserialize(descriptor, state)?.transcode_to()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 1_000_000_000_000;

    fn times(state: &DesiredState) -> Vec<u64> {
        state.instance.as_ref().unwrap().schedule.iter().map(|entry| entry.time).collect()
    }

    #[test]
    fn reads_steps_with_relative_times() {
        let json = r#"[
            {"after": 0, "state": {"revision": 1}},
            {"after": 1.5, "state": {"revision": 2, "instance": {
                "schedule": [{}, {"time": 7}, {"time": "8"}, {"time": "+2.5"}]
            }}}
        ]"#;
        let steps = steps_from_json(json, START).unwrap();
        assert_eq!(steps.iter().map(|step| step.after.as_millis()).collect::<Vec<_>>(), [0, 1500]);
        assert_eq!(steps[0].state, DesiredState { revision: 1, instance: None });
        assert_eq!(times(&steps[1].state), [0, 7, 8, START + 2_500_000_000]);
    }

    #[test]
    fn replaces_relative_times_in_parameters() {
        let mut params = serde_json::json!({"a": [{"start": "+1.5"}, "+x"], "b": "1.5", "c": 2});
        replace_relative_times(&mut params, START).unwrap();
        assert_eq!(params, serde_json::json!({"a": [{"start": START + 1_500_000_000}, "+x"], "b": "1.5", "c": 2}));
    }

    #[test]
    fn one_state_is_one_step() {
        let json = r#"{"revision": 3, "instance": {"schedule": [{"time": "+1"}]}}"#;
        let steps = steps_from_json(json, START).unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].after, Duration::ZERO);
        assert_eq!(times(&steps[0].state), [START + 1_000_000_000]);
    }

    #[test]
    fn rejects_invalid_steps() {
        for json in [
            "[]",
            r#"[{"after": 0}]"#,
            r#"[{"state": {}}]"#,
            r#"[{"after": -1, "state": {}}]"#,
            r#"[{"after": 2, "state": {}}, {"after": 1, "state": {}}]"#,
            r#"{"instance": {"schedule": [{"time": "+x"}]}}"#,
        ] {
            assert!(steps_from_json(json, START).is_err(), "{json}");
        }
    }
}
