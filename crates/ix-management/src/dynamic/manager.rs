//! Compares the desired state with the running instance and applies the difference.

use std::{path::PathBuf, time::Instant};

use ix_control::v1::{self, DesiredState, function_message::Message};
use tokio::sync::mpsc;

use super::{
    Context, Direction, DynamicFunction, PortFailure,
    desired::{Desired, DesiredPort, InstanceSpec, ParamSet},
    ports::Ports,
};
use crate::desired_state::{Failure, result_message};

struct Instance<F: DynamicFunction> {
    spec: InstanceSpec<F::Config>,
    params: ParamSet<F::Params>,
    inputs: Ports<F::Input>,
    outputs: Ports<F::Output>,
    // Dropped after the inputs and outputs, which can use it.
    function: F,
}

impl<F: DynamicFunction> Instance<F> {
    fn set_ports(&mut self, inputs: Vec<DesiredPort>, outputs: Vec<DesiredPort>) -> Vec<Message> {
        let mut messages = self.inputs.set(inputs);
        messages.extend(self.outputs.set(outputs));
        messages
    }

    fn set_params(&mut self, params: ParamSet<F::Params>) -> Vec<Message> {
        if self.params.message == params.message {
            return Vec::new();
        }
        let Self { inputs, outputs, function, .. } = self;
        let mut messages = inputs.update(|input, port| function.update_input(input, port, &params.native));
        messages.extend(outputs.update(|output, port| function.update_output(output, port, &params.native)));
        self.params = params;
        messages
    }
}

/// Owns the instance of the process. The functions block.
pub struct Manager<F: DynamicFunction> {
    domain: PathBuf,
    failures: mpsc::UnboundedSender<PortFailure>,
    instance: Option<Instance<F>>,
    /// The number of attempts to open an input or output.
    attempts: u64,
    messages: Vec<Message>,
}

impl<F: DynamicFunction> Manager<F> {
    pub fn new(domain: PathBuf, failures: mpsc::UnboundedSender<PortFailure>) -> Self {
        Self { domain, failures, instance: None, attempts: 0, messages: Vec::new() }
    }

    /// The messages for the control plane since the last call.
    pub fn take_messages(&mut self) -> Vec<Message> {
        std::mem::take(&mut self.messages)
    }

    /// Reports the state of all inputs and outputs to a new connection.
    pub fn report_all(&mut self) {
        self.messages = match &self.instance {
            Some(instance) => instance.inputs.messages().chain(instance.outputs.messages()).collect(),
            None => Vec::new(),
        };
    }

    pub fn apply(&mut self, state: DesiredState) {
        let DesiredState { revision, instance } = state;
        let result = match instance {
            Some(instance) => self.apply_instance(instance),
            None => {
                self.stop();
                Ok(())
            }
        };
        let name = self.instance.as_ref().map(|instance| instance.spec.name.clone()).unwrap_or_default();
        self.messages.push(result_message(revision, result, name));
    }

    fn apply_instance(&mut self, instance: v1::Instance) -> Result<(), Failure> {
        let Desired { spec, native, params, inputs, outputs } =
            Desired::<F>::check(instance).map_err(Failure::Rejected)?;
        let messages = match &mut self.instance {
            Some(instance) if instance.spec == spec => {
                let mut messages = instance.set_ports(inputs, outputs);
                messages.extend(instance.set_params(params));
                messages
            }
            _ => {
                // The new instance can use the same resources, so the old one ends first.
                self.stop();
                let context = Context { domain: self.domain.clone(), name: spec.name.clone() };
                let function = F::create(&native, context).map_err(|error| Failure::Failed(error.to_string()))?;
                tracing::info!("created the instance {}", spec.name);
                let instance = self.instance.insert(Instance {
                    spec,
                    params,
                    inputs: Ports::new(Direction::Input),
                    outputs: Ports::new(Direction::Output),
                    function,
                });
                instance.set_ports(inputs, outputs)
            }
        };
        self.messages.extend(messages);
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(instance) = self.instance.take() {
            tracing::info!("stopping the instance {}", instance.spec.name);
        }
    }

    /// The time at which `open_next` has something to do. Is empty if there is nothing.
    pub fn next_attempt(&self) -> Option<Instant> {
        let instance = self.instance.as_ref()?;
        instance.inputs.next_attempt().into_iter().chain(instance.outputs.next_attempt()).min()
    }

    /// Opens one input or output, so that a new state is applied before the others are opened.
    pub fn open_next(&mut self) {
        let Some(Instance { params, inputs, outputs, function, .. }) = &mut self.instance else { return };
        let params = &params.native;
        self.attempts += 1;
        let (number, failures) = (self.attempts, &self.failures);
        let is_input = match (inputs.next_attempt(), outputs.next_attempt()) {
            (Some(input), Some(output)) => input <= output,
            (input, _) => input.is_some(),
        };
        let message = if is_input {
            inputs.open_next(number, failures, |port, monitor| function.open_input(port, params, monitor))
        } else {
            outputs.open_next(number, failures, |port, monitor| function.open_output(port, params, monitor))
        };
        self.messages.extend(message);
    }

    pub fn handle_failure(&mut self, failure: PortFailure) {
        let Some(instance) = &mut self.instance else { return };
        self.messages.extend(match failure.direction {
            Direction::Input => instance.inputs.handle_failure(&failure),
            Direction::Output => instance.outputs.handle_failure(&failure),
        });
    }
}
