use ix_control::v1::{Instance, Result as Applied, function_message::Message, result::Outcome};
use ix_proto::InvalidField;

pub fn check_names(instance: &Instance) -> Result<(), InvalidField> {
    if instance.name.is_empty() {
        return Err(InvalidField::missing("name"));
    }
    check_unique("outputs", "output", instance.outputs.iter().map(|flow| &flow.output))?;
    check_unique("outputs", "flow_id", instance.outputs.iter().map(|flow| &flow.flow_id))?;
    check_unique("connections", "input", instance.connections.iter().map(|connection| &connection.input))?;
    check_unique("assets", "slot", instance.assets.iter().map(|asset| &asset.slot))
}

fn check_unique<'a>(
    list: &str,
    field: &str,
    values: impl Iterator<Item = &'a String> + Clone,
) -> Result<(), InvalidField> {
    for (index, value) in values.clone().enumerate() {
        let path = || format!("{list}[{index}].{field}");
        if value.is_empty() {
            return Err(InvalidField::missing(&path()));
        }
        if values.clone().take(index).any(|earlier| earlier == value) {
            return Err(InvalidField::new(path(), format!("{value} is used twice")));
        }
    }
    Ok(())
}

pub enum Failure {
    /// Nothing has changed.
    Rejected(InvalidField),
    /// There is no instance now.
    Failed(String),
}

/// `instance` is the name of the instance that runs now, or empty.
pub fn result_message(revision: u64, result: Result<(), Failure>, instance: String) -> Message {
    let (outcome, error) = match result {
        Ok(()) => (Outcome::Applied, String::new()),
        Err(Failure::Rejected(error)) => (Outcome::Rejected, error.to_string()),
        Err(Failure::Failed(error)) => (Outcome::Failed, error),
    };
    if outcome != Outcome::Applied {
        tracing::warn!("revision {revision}: {}: {error}", outcome.as_str_name());
    }
    Message::Result(Applied { revision, outcome: outcome.into(), error, instance })
}
