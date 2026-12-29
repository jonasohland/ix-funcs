use ix_control::v1::{Instance, ScheduledParams};
use ix_proto::{InvalidField, ToNative, unpack, unpack_boxed};

use super::{DynamicFunction, Names, Native};
use crate::desired_state::check_names;

/// The maximum number of inputs and of outputs. The queue for messages must have enough space for a report to a new
/// connection and the changes of a state that is received at the same time.
const MAX_PORTS: usize = 512;

/// A state that has been checked.
pub struct Desired<F: DynamicFunction> {
    pub spec: InstanceSpec<F::Config>,
    pub native: Native<F::Config>,
    pub params: ParamSet<F::Params>,
    pub inputs: Vec<DesiredPort>,
    pub outputs: Vec<DesiredPort>,
}

/// A difference in these values creates a new instance.
#[derive(PartialEq)]
pub struct InstanceSpec<Config> {
    pub name: String,
    pub config: Config,
}

pub struct ParamSet<Params: ToNative> {
    pub message: Params,
    pub native: Box<Params::Native>,
}

/// A difference in these values closes an input or output and opens it again.
#[derive(Clone, PartialEq)]
pub struct DesiredPort {
    pub name: String,
    pub flow_id: String,
}

impl<F: DynamicFunction> Desired<F> {
    pub fn check(instance: Instance) -> Result<Self, InvalidField> {
        check_count("connections", instance.connections.len())?;
        check_count("outputs", instance.outputs.len())?;
        check_names(&instance)?;
        check_unused(&instance)?;
        if let Some(index) = instance.connections.iter().position(|connection| connection.flow_id.is_empty()) {
            return Err(InvalidField::missing(&format!("connections[{index}].flow_id")));
        }
        let (config, native) = unpack::<F::Config>(instance.config.as_ref(), "config")?;
        F::check(&native).map_err(|error| error.within("config"))?;

        const PATH: &str = "schedule[0].params";
        let (message, params) = unpack_boxed::<F::Params>(only_entry(&instance.schedule)?.params.as_ref(), PATH)?;
        let names = Names {
            inputs: instance.connections.iter().map(|connection| &*connection.input).collect(),
            outputs: instance.outputs.iter().map(|flow| &*flow.output).collect(),
        };
        F::check_params(&native, &params, &names).map_err(|error| error.within(PATH))?;

        let port = |name, flow_id| DesiredPort { name, flow_id };
        Ok(Self {
            spec: InstanceSpec { name: instance.name, config },
            native,
            params: ParamSet { message, native: params },
            inputs: instance.connections.into_iter().map(|input| port(input.input, input.flow_id)).collect(),
            outputs: instance.outputs.into_iter().map(|output| port(output.output, output.flow_id)).collect(),
        })
    }
}

fn check_count(list: &str, count: usize) -> Result<(), InvalidField> {
    if count > MAX_PORTS {
        return Err(InvalidField::new(list, format!("has {count} entries, the maximum is {MAX_PORTS}")));
    }
    Ok(())
}

fn check_unused(instance: &Instance) -> Result<(), InvalidField> {
    let reason = "is not used by a function with dynamic inputs and outputs";
    if !instance.assets.is_empty() {
        return Err(InvalidField::new("assets", reason));
    }
    if instance.deadline_offset != 0 {
        return Err(InvalidField::new("deadline_offset", reason));
    }
    Ok(())
}

fn only_entry(schedule: &[ScheduledParams]) -> Result<&ScheduledParams, InvalidField> {
    match schedule {
        [entry] if entry.time == 0 => Ok(entry),
        [_] => Err(InvalidField::new("schedule[0].time", "must be 0, because the parameters are used at once")),
        _ => Err(InvalidField::new("schedule", format!("has {} entries instead of 1", schedule.len()))),
    }
}
