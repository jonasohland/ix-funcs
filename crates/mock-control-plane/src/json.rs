use std::{error::Error, time::Duration};

use ix_control::v1::{DesiredState, Row};
use prost_reflect::{DescriptorPool, DynamicMessage, prost::Message};
use prost_types::Any;
use serde_json::Value;

const DESIRED_STATE: &str = "ix.control.v1.DesiredState";

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// A state and rows of tables that are sent some time after the start.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub after: Duration,
    /// Is empty if only rows change.
    pub state: Option<DesiredState>,
    /// The rows that change. The others keep their values.
    pub rows: Vec<Row>,
}

/// Reads a state from the JSON format of protobuf. The config and the parameters have their type
/// in the field `@type`, for example `type.googleapis.com/ix.video_invert.v1.Config`.
pub fn state_from_json(json: &str) -> Result<DesiredState> {
    read_message(DESIRED_STATE, serde_json::from_str(json)?)
}

/// Reads one state, or a list of steps such as `{"after": 1.5, "state": {...}}`. `after` is the time
/// in seconds after the start, in ascending order.
///
/// A step can also have the field `rows`, with or without `state`:
///
/// ```json
/// {"after": 5, "rows": [{"table": "fields", "index": 0, "value": {"@type": "...", "text": "1:0"}}]}
/// ```
///
/// A value is a complete row with its type, like the config. Fields that it does not have get their
/// defaults, and a row without a value has only defaults.
///
/// The time of a schedule entry can also be relative to the start, for example `"time": "+2.5"`. The same
/// applies to each text in its parameters that is a `+` and a number, such as the start of a transition.
/// This does not apply to rows, because a label can be such a text. `start` is the TAI time of the start in
/// nanoseconds.
pub fn steps_from_json(json: &str, start: u64) -> Result<Vec<Step>> {
    let steps = match serde_json::from_str(json)? {
        Value::Array(steps) => steps.into_iter().map(|step| read_step(step, start)).collect::<Result<Vec<_>>>()?,
        state => vec![Step { after: Duration::ZERO, state: Some(read_state(state, start)?), rows: Vec::new() }],
    };
    if !steps.is_sorted_by_key(|step| step.after) {
        return Err("the steps are not in ascending order".into());
    }
    if steps.iter().all(|step| step.state.is_none()) {
        return Err("no step has a `state`".into());
    }
    Ok(steps)
}

fn read_step(mut step: Value, start: u64) -> Result<Step> {
    let after = step["after"].as_f64().ok_or("a step has no number `after`")?;
    let state = step.get_mut("state").map(|state| read_state(state.take(), start)).transpose()?;
    let rows = match step.get_mut("rows").map(Value::take) {
        Some(Value::Array(rows)) => rows.into_iter().map(read_row).collect::<Result<_>>()?,
        Some(_) => return Err("the `rows` of a step are not a list".into()),
        None if state.is_none() => return Err("a step has no `state` and no `rows`".into()),
        None => Vec::new(),
    };
    Ok(Step { after: Duration::try_from_secs_f64(after)?, state, rows })
}

fn read_row(mut row: Value) -> Result<Row> {
    let fields = row.as_object_mut().ok_or("a row is not an object")?;
    let value = match fields.remove("value") {
        Some(value) => read_message::<Any>("google.protobuf.Any", value)?.value,
        None => Vec::new(),
    };
    Ok(Row { value, ..read_message("ix.control.v1.Row", row)? })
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
    read_message(DESIRED_STATE, state)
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

fn read_message<M: Message + Default>(name: &str, value: Value) -> Result<M> {
    let pool = DescriptorPool::decode(include_bytes!(concat!(env!("OUT_DIR"), "/descriptors.bin")).as_slice())?;
    let descriptor = pool.get_message_by_name(name).expect("the definitions have the message");
    Ok(DynamicMessage::deserialize(descriptor, value)?.transcode_to()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 1_000_000_000_000;

    fn times(step: &Step) -> Vec<u64> {
        step.state.as_ref().unwrap().instance.as_ref().unwrap().schedule.iter().map(|entry| entry.time).collect()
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
        assert_eq!(steps[0].state, Some(DesiredState { revision: 1, instance: None }));
        assert_eq!(times(&steps[1]), [0, 7, 8, START + 2_500_000_000]);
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
        assert_eq!(times(&steps[0]), [START + 1_000_000_000]);
    }

    #[test]
    fn reads_rows() {
        let json = r#"[
            {"after": 0, "state": {"revision": 1}, "rows": [
                {"table": "sources", "index": 2, "value": {
                    "@type": "type.googleapis.com/ix.multiviewer.v1.Source", "label": "+1", "tally": "TALLY_RED"
                }},
                {"table": "sources", "index": 3}
            ]},
            {"after": 1, "rows": [{"table": "offsets", "value": {
                "@type": "type.googleapis.com/ix.testing.v1.Offset", "value": 5
            }}]}
        ]"#;
        let steps = steps_from_json(json, START).unwrap();
        let row = |table: &str, index, value: &[u8]| Row { table: table.into(), index, value: value.into() };
        assert_eq!(steps[0].rows, [row("sources", 2, b"\x0a\x02+1\x10\x02"), row("sources", 3, b"")]);
        assert_eq!(steps[1].state, None);
        assert_eq!(steps[1].rows, [row("offsets", 0, b"\x08\x05")]);
    }

    #[test]
    fn an_asset_can_have_a_description() {
        let json = r#"{"instance": {"assets": [{
            "slot": "background", "sha256": "AAEC", "size": 5529600,
            "info": {"@type": "type.googleapis.com/ix.multiviewer.v1.Background", "width": 16, "height": 2}
        }]}}"#;
        let asset = &state_from_json(json).unwrap().instance.unwrap().assets[0];
        assert_eq!((&*asset.sha256, asset.size), (&[0, 1, 2][..], 5_529_600));
        let info = asset.info.as_ref().unwrap();
        assert_eq!(info.type_url, "type.googleapis.com/ix.multiviewer.v1.Background");
        assert_eq!(info.value, b"\x08\x10\x10\x02");
    }

    #[test]
    fn rejects_invalid_steps() {
        for json in [
            "[]",
            r#"[{"after": 0}]"#,
            r#"[{"state": {}}]"#,
            r#"[{"after": -1, "state": {}}]"#,
            r#"[{"after": 2, "state": {}}, {"after": 1, "state": {}}]"#,
            r#"[{"after": 0, "rows": []}]"#,
            r#"[{"after": 0, "state": {}, "rows": {}}]"#,
            r#"[{"after": 0, "state": {}, "rows": [1]}]"#,
            r#"[{"after": 0, "state": {}, "rows": [{"table": "a", "row": 1}]}]"#,
            r#"[{"after": 0, "state": {}, "rows": [{"value": {"value": 1}}]}]"#,
            r#"[{"after": 0, "state": {}, "rows": [{"value": {"@type": "type.googleapis.com/ix.testing.v1.X"}}]}]"#,
            r#"{"instance": {"schedule": [{"time": "+x"}]}}"#,
        ] {
            assert!(steps_from_json(json, START).is_err(), "{json}");
        }
    }
}
