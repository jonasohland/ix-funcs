//! Compares the desired state with the running instance and applies the difference.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use ix_control::v1::{
    Connection, DesiredState, FunctionMessage, InputStatus, Instance, OutputFlow, Result as Applied,
    function_message::Message as Outgoing, input_status::State, result::Outcome,
};
use ix_core::{Context, Event, MediaFunction, NativeParams, Running, Schedule, Setup, mxl::Instance as Mxl};
use ix_proto::{InvalidField, ToNative};
use prost::Name;
use prost_types::Any;
use tokio::sync::mpsc;

/// The time between two attempts to open a flow.
pub const RETRY: Duration = Duration::from_millis(100);

/// A desired connection of an input.
struct Link {
    flow_id: String,
    state: State,
    error: String,
    /// The flow is open and belongs to the loop.
    open: bool,
}

struct Active<F: MediaFunction> {
    /// The last state that was applied.
    revision: u64,
    name: String,
    outputs: Vec<OutputFlow>,
    config: F::Config,
    running: Running<NativeParams<F>>,
    links: BTreeMap<String, Link>,
}

/// A state that has been checked.
struct Desired<F: MediaFunction> {
    revision: u64,
    name: String,
    outputs: Vec<OutputFlow>,
    config: F::Config,
    native: <F::Config as ToNative>::Native,
    connections: Vec<Connection>,
    schedule: Schedule<NativeParams<F>>,
}

/// Owns the instance of the process. The functions block.
pub struct Manager<F: MediaFunction> {
    mxl: Arc<Mxl>,
    gpu: Option<i32>,
    events: mpsc::Sender<Event>,
    active: Option<Active<F>>,
    messages: Vec<FunctionMessage>,
}

impl<F: MediaFunction> Manager<F> {
    pub fn new(mxl: Arc<Mxl>, gpu: Option<i32>, events: mpsc::Sender<Event>) -> Self {
        Self { mxl, gpu, events, active: None, messages: Vec::new() }
    }

    /// The messages for the control plane since the last call.
    pub fn take_messages(&mut self) -> Vec<FunctionMessage> {
        std::mem::take(&mut self.messages)
    }

    /// The last state that was applied, or 0 without an instance.
    pub fn revision(&self) -> u64 {
        self.active.as_ref().map_or(0, |active| active.revision)
    }

    pub fn is_opening(&self) -> bool {
        self.active.as_ref().is_some_and(|active| active.links.values().any(|link| !link.open))
    }

    pub fn apply(&mut self, state: DesiredState) {
        let (outcome, error) = match state.instance.map(|instance| check::<F>(state.revision, instance)).transpose() {
            Err(error) => (Outcome::Rejected, error.to_string()),
            Ok(None) => {
                self.stop();
                (Outcome::Applied, String::new())
            }
            Ok(Some(desired)) => match self.update(desired) {
                Ok(()) => (Outcome::Applied, String::new()),
                Err(Failure::Rejected(error)) => (Outcome::Rejected, error.to_string()),
                Err(Failure::Failed(error)) => {
                    self.stop();
                    (Outcome::Failed, error)
                }
            },
        };
        if outcome != Outcome::Applied {
            tracing::warn!("revision {}: {}: {error}", state.revision, outcome.as_str_name());
        }
        let result = Applied {
            revision: state.revision,
            outcome: outcome.into(),
            error,
            instance: self.active.as_ref().map(|active| active.name.clone()).unwrap_or_default(),
        };
        self.messages.push(FunctionMessage { message: Some(Outgoing::Result(result)) });
        self.open_inputs();
    }

    fn update(&mut self, desired: Desired<F>) -> Result<(), Failure> {
        let unchanged = self.active.as_ref().is_some_and(|active| {
            active.name == desired.name && active.outputs == desired.outputs && active.config == desired.config
        });
        let connections = desired.connections;
        if unchanged {
            let active = self.active.as_mut().expect("the instance is active");
            check_inputs(&active.running, &connections).map_err(Failure::Rejected)?;
            active.running.set_schedule(desired.schedule);
            active.revision = desired.revision;
        } else {
            // The new instance can have the same output flows, so the old one ends first.
            self.stop();
            let failed = |error: ix_core::Error| Failure::Failed(error.to_string());
            let mut setup = Setup::new(Context {
                mxl: self.mxl.clone(),
                name: desired.name.clone(),
                gpu: self.gpu,
                outputs: desired.outputs.iter().map(|flow| (flow.output.clone(), flow.flow_id.clone())).collect(),
            });
            F::setup(&desired.native, &mut setup).map_err(failed)?;
            let events = self.events.clone();
            let running = setup
                .start(desired.schedule, move |event| {
                    if events.try_send(event).is_err() {
                        tracing::warn!("an event is lost, because the queue is full");
                    }
                })
                .map_err(failed)?;
            // The inputs are only known now.
            check_inputs(&running, &connections).map_err(|error| Failure::Failed(error.to_string()))?;
            tracing::info!("created the instance {}", desired.name);
            self.active = Some(Active {
                revision: desired.revision,
                name: desired.name,
                outputs: desired.outputs,
                config: desired.config,
                running,
                links: BTreeMap::new(),
            });
        }
        self.set_connections(connections);
        Ok(())
    }

    /// Changes the desired connections. An input keeps its flow until the new one is open.
    fn set_connections(&mut self, connections: Vec<Connection>) {
        let Some(active) = &mut self.active else { return };
        let mut old = std::mem::take(&mut active.links);
        for Connection { input, flow_id } in connections {
            let link = match old.remove(&input) {
                Some(link) if link.flow_id == flow_id => link,
                _ => {
                    let link = Link { flow_id, state: State::Opening, error: String::new(), open: false };
                    self.messages.push(status(&input, &link));
                    link
                }
            };
            active.links.insert(input, link);
        }
        for input in old.keys() {
            if let Err(error) = active.running.disconnect(input) {
                tracing::error!("cannot disconnect the input {input}: {error}");
            }
        }
    }

    /// Tries once to open the flows that are not open yet.
    pub fn open_inputs(&mut self) {
        let Some(active) = &mut self.active else { return };
        for (input, link) in active.links.iter_mut().filter(|(_, link)| !link.open) {
            let (state, error) = match active.running.connect(input, &link.flow_id) {
                Ok(()) => {
                    // The loop reports when it uses the flow.
                    link.open = true;
                    continue;
                }
                Err(error @ ix_core::Error::Format(_)) => (State::NotAccepted, error.to_string()),
                Err(error) => (State::Opening, error.to_string()),
            };
            if (link.state, &link.error) != (state, &error) {
                tracing::info!("cannot open the flow {} for the input {input}: {error}", link.flow_id);
                link.state = state;
                link.error = error;
                self.messages.push(status(input, link));
            }
        }
    }

    pub fn handle(&mut self, event: Event) {
        let Some(active) = &mut self.active else { return };
        let (input, flow_id, state) = match &event {
            Event::Connected { input, flow_id } => (input, flow_id, State::Connected),
            Event::Closed { input, flow_id } => (input, flow_id, State::Opening),
            Event::Disconnected { .. } => {
                active.running.collect();
                return;
            }
            Event::Failed { .. } => return,
        };
        // Releases the previous flow of the input.
        active.running.collect();
        // An event can be older than the last change of the connection.
        let Some(link) = active.links.get_mut(input).filter(|link| link.open && link.flow_id == *flow_id) else {
            return;
        };
        match state {
            State::Connected => tracing::info!("the input {input} is connected to the flow {flow_id}"),
            _ => tracing::info!("the flow {flow_id} of the input {input} is closed"),
        }
        link.open = state == State::Connected;
        link.state = state;
        link.error.clear();
        self.messages.push(status(input, link));
    }

    /// Reports the state of all inputs to a new connection.
    pub fn report_inputs(&mut self) {
        self.messages.clear();
        if let Some(active) = &self.active {
            self.messages.extend(active.links.iter().map(|(input, link)| status(input, link)));
        }
    }

    pub fn stop(&mut self) {
        let Some(active) = self.active.take() else { return };
        let name = active.name;
        match active.running.stop() {
            Ok(loops) => {
                for stats in loops {
                    tracing::info!("stopped the instance {name}: {stats}");
                }
            }
            Err(error) => tracing::error!("the instance {name} has stopped with an error: {error}"),
        }
    }
}

enum Failure {
    /// Nothing has changed.
    Rejected(InvalidField),
    Failed(String),
}

fn status(input: &str, link: &Link) -> FunctionMessage {
    FunctionMessage {
        message: Some(Outgoing::Input(InputStatus {
            input: input.into(),
            flow_id: link.flow_id.clone(),
            state: link.state.into(),
            error: link.error.clone(),
        })),
    }
}

fn check_inputs<Params: Clone + Send + 'static>(
    running: &Running<Params>,
    connections: &[Connection],
) -> Result<(), InvalidField> {
    for (index, connection) in connections.iter().enumerate() {
        if !running.inputs().any(|input| input == connection.input) {
            let reason = format!("the function has no input {}", connection.input);
            return Err(InvalidField::new(format!("connections[{index}].input"), reason));
        }
    }
    Ok(())
}

/// Checks everything that does not need the instance.
fn check<F: MediaFunction>(revision: u64, mut instance: Instance) -> Result<Desired<F>, InvalidField> {
    if instance.name.is_empty() {
        return Err(InvalidField::missing("name"));
    }
    let outputs: Vec<&str> = instance.outputs.iter().map(|flow| flow.output.as_str()).collect();
    check_unique("outputs", "output", &outputs)?;
    let flow_ids: Vec<&str> = instance.outputs.iter().map(|flow| flow.flow_id.as_str()).collect();
    check_unique("outputs", "flow_id", &flow_ids)?;
    let inputs: Vec<&str> = instance.connections.iter().map(|connection| connection.input.as_str()).collect();
    check_unique("connections", "input", &inputs)?;

    // The order has no meaning, so another order must not create a new instance.
    instance.outputs.sort_by(|a, b| a.output.cmp(&b.output));

    let (config, native) = decode::<F::Config>(instance.config.as_ref(), "config")?;
    F::check(&native).map_err(|error| error.within("config"))?;
    let mut sets = Vec::with_capacity(instance.schedule.len());
    for (index, entry) in instance.schedule.iter().enumerate() {
        let path = format!("schedule[{index}].params");
        let (_, params) = decode::<F::Params>(entry.params.as_ref(), &path)?;
        F::check_params(&native, &params).map_err(|error| error.within(&path))?;
        sets.push((entry.time, params));
    }
    let schedule = Schedule::new(sets).map_err(|error| InvalidField::new("schedule", error.to_string()))?;
    Ok(Desired {
        revision,
        name: instance.name,
        outputs: instance.outputs,
        config,
        native,
        connections: instance.connections,
        schedule,
    })
}

fn check_unique(list: &str, field: &str, values: &[&str]) -> Result<(), InvalidField> {
    for (index, value) in values.iter().enumerate() {
        let path = || format!("{list}[{index}].{field}");
        if value.is_empty() {
            return Err(InvalidField::missing(&path()));
        }
        if values[..index].contains(value) {
            return Err(InvalidField::new(path(), format!("{value} is used twice")));
        }
    }
    Ok(())
}

fn decode<M: Name + Default + ToNative>(any: Option<&Any>, path: &str) -> Result<(M, M::Native), InvalidField> {
    let any = any.ok_or_else(|| InvalidField::missing(path))?;
    let message: M = any.to_msg().map_err(|error| InvalidField::new(path, error.to_string()))?;
    let native = message.to_native().map_err(|error| error.within(path))?;
    Ok((message, native))
}

#[cfg(test)]
mod tests {
    use ix_control::v1::ScheduledParams;
    use ix_testing::{Invert, format, proto};

    use super::*;

    #[test]
    fn the_order_of_the_outputs_has_no_meaning() {
        let outputs = |names: [&str; 2]| {
            let flow = |name: &str| OutputFlow { output: name.into(), flow_id: format!("flow-{name}") };
            let instance = Instance {
                name: "test".into(),
                outputs: names.map(flow).into(),
                config: Some(Any::from_msg(&proto::Config { format: Some(format()) }).unwrap()),
                connections: Vec::new(),
                schedule: vec![ScheduledParams {
                    time: 0,
                    params: Some(Any::from_msg(&proto::Params::default()).unwrap()),
                }],
            };
            check::<Invert>(1, instance).map(|desired| desired.outputs).unwrap()
        };
        assert_eq!(outputs(["fill", "key"]), outputs(["key", "fill"]));
    }
}
