use ix_control::v1::{self, Connection, Instance, OutputFlow, ScheduledParams};
use ix_core::{AssetSpec, MediaFunction, NativeParams, Running, Schedule};
use ix_proto::{InvalidField, ToNative, unpack};

/// A state that has been checked.
pub struct Desired<F: MediaFunction> {
    pub revision: u64,
    pub spec: InstanceSpec<F::Config>,
    pub native: NativeConfig<F>,
    pub schedule: Schedule<NativeParams<F>>,
    pub slots: Slots,
}

#[derive(PartialEq)]
pub struct InstanceSpec<Config> {
    pub name: String,
    pub outputs: Vec<OutputFlow>,
    pub config: Config,
}

type NativeConfig<F> = <<F as MediaFunction>::Config as ToNative>::Native;

/// The parts of a state that refer to inputs and asset slots of the instance.
pub struct Slots {
    pub connections: Vec<Connection>,
    /// With their slots.
    pub assets: Vec<(String, AssetSpec)>,
}

impl Slots {
    pub fn check<Params: Clone + Send + 'static>(&self, running: &Running<Params>) -> Result<(), InvalidField> {
        for (index, connection) in self.connections.iter().enumerate() {
            if !running.inputs().any(|input| input == connection.input) {
                let reason = format!("the function has no input {}", connection.input);
                return Err(InvalidField::new(format!("connections[{index}].input"), reason));
            }
        }
        for (index, (slot, spec)) in self.assets.iter().enumerate() {
            running.load(slot, spec).map_err(|error| error.within(&format!("assets[{index}]")))?;
        }
        Ok(())
    }
}

impl<F: MediaFunction> Desired<F> {
    /// Checks everything that does not need the instance.
    pub fn check(revision: u64, mut instance: Instance) -> Result<Self, InvalidField> {
        check_names(&instance)?;
        let assets = check_assets(instance.assets)?;
        // The order has no meaning, so another order must not create a new instance.
        instance.outputs.sort_by(|a, b| a.output.cmp(&b.output));
        let (config, native) = unpack::<F::Config>(instance.config.as_ref(), "config")?;
        F::check(&native).map_err(|error| error.within("config"))?;
        let schedule = check_schedule::<F>(&native, &instance.schedule)?;
        Ok(Self {
            revision,
            spec: InstanceSpec { name: instance.name, outputs: instance.outputs, config },
            native,
            schedule,
            slots: Slots { connections: instance.connections, assets },
        })
    }
}

fn check_names(instance: &Instance) -> Result<(), InvalidField> {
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

fn check_assets(assets: Vec<v1::Asset>) -> Result<Vec<(String, AssetSpec)>, InvalidField> {
    let check = |(index, asset): (usize, v1::Asset)| {
        let sha256 = asset.sha256.try_into().map_err(|wrong: Vec<u8>| {
            InvalidField::new(format!("assets[{index}].sha256"), format!("has {} bytes instead of 32", wrong.len()))
        })?;
        if asset.size == 0 {
            return Err(InvalidField::new(format!("assets[{index}].size"), "is 0"));
        }
        Ok((asset.slot, AssetSpec { sha256, size: asset.size, info: asset.info }))
    };
    assets.into_iter().enumerate().map(check).collect()
}

fn check_schedule<F: MediaFunction>(
    config: &NativeConfig<F>,
    entries: &[ScheduledParams],
) -> Result<Schedule<NativeParams<F>>, InvalidField> {
    let mut sets = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let path = format!("schedule[{index}].params");
        let (_, params) = unpack::<F::Params>(entry.params.as_ref(), &path)?;
        F::check_params(config, &params).map_err(|error| error.within(&path))?;
        sets.push((entry.time, params));
    }
    Schedule::new(sets).map_err(|error| InvalidField::new("schedule", error.to_string()))
}

#[cfg(test)]
mod tests {
    use ix_testing::{Invert, format, proto};

    use super::*;

    #[test]
    fn the_order_of_the_outputs_has_no_meaning() {
        let outputs = |names: [&str; 2]| {
            let flow = |name: &str| OutputFlow { output: name.into(), flow_id: format!("flow-{name}") };
            let instance = Instance {
                name: "test".into(),
                outputs: names.map(flow).into(),
                config: Some(prost_types::Any::from_msg(&proto::Config { format: Some(format()) }).unwrap()),
                connections: Vec::new(),
                schedule: vec![ScheduledParams {
                    time: 0,
                    params: Some(prost_types::Any::from_msg(&proto::Params::default()).unwrap()),
                }],
                assets: Vec::new(),
            };
            Desired::<Invert>::check(1, instance).map(|desired| desired.spec.outputs).unwrap()
        };
        assert_eq!(outputs(["fill", "key"]), outputs(["key", "fill"]));
    }
}
