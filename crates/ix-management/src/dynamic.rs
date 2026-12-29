//! Functions whose inputs and outputs are added and removed while they run.

mod desired;
mod manager;
mod ports;
mod serve;

use std::{
    error::Error,
    fmt::{self, Display, Formatter},
    path::PathBuf,
};

use ix_proto::{InvalidField, ToNative};
use prost::Name;
use tokio::sync::mpsc;

pub use self::serve::serve_dynamic;

type Native<M> = <M as ToNative>::Native;

/// A function that has any number of inputs and outputs, and no loops of `ix-core`. The value is the part of an
/// instance that all inputs and outputs share. It is dropped after them.
///
/// The parameters have the settings of the inputs and outputs, and refer to them by name.
///
/// The functions are called one after the other and can block, but no state is applied and no other input or
/// output is opened in this time.
pub trait DynamicFunction: Sized + Send + 'static {
    const NAME: &str;
    const VERSION: &str;

    /// The messages from the control plane. They are checked during the conversion to C structs.
    type Config: Name + Default + PartialEq + ToNative + Send;
    type Params: Name + Default + PartialEq + ToNative<Native: Send> + Send;

    /// An open input. Dropping it must end its work and release its flow and all other resources, because the next
    /// one can use the same.
    type Input: Send;
    /// The same for an output.
    type Output: Send;

    /// Checks rules that depend on several fields of the config. An error in this function or `check_params`
    /// rejects the state, and nothing changes. The path starts in the message.
    fn check(_config: &Native<Self::Config>) -> Result<(), InvalidField> {
        Ok(())
    }

    /// Checks rules that depend on several fields of the parameters, on the config, or on the inputs and outputs
    /// that must be open. `open_input` and `open_output` are only called with parameters that were accepted here.
    fn check_params(
        config: &Native<Self::Config>,
        params: &Native<Self::Params>,
        names: &Names,
    ) -> Result<(), InvalidField>;

    fn create(config: &Native<Self::Config>, context: Context) -> Result<Self, Box<dyn Error + Send + Sync>>;

    /// Is called again after 100 ms if it returns an error, for example because the flow does not exist yet.
    fn open_input(
        &mut self,
        port: Port,
        params: &Native<Self::Params>,
        monitor: Monitor,
    ) -> Result<Self::Input, PortError>;

    /// The same as `open_input`.
    fn open_output(
        &mut self,
        port: Port,
        params: &Native<Self::Params>,
        monitor: Monitor,
    ) -> Result<Self::Output, PortError>;

    /// Is called for each open input when the parameters have changed, also if the change is in another part of
    /// them. Inputs and outputs that are not needed anymore are already closed, and new ones are not open yet.
    fn update_input(&mut self, input: &mut Self::Input, port: Port, params: &Native<Self::Params>) -> Update;

    /// The same as `update_input`.
    fn update_output(&mut self, output: &mut Self::Output, port: Port, params: &Native<Self::Params>) -> Update;
}

/// What an instance gets from outside, in addition to its config.
pub struct Context {
    /// The directory of the MXL domain, which also has the packet flows.
    pub domain: PathBuf,
    /// The name of the instance.
    pub name: String,
}

/// An input or output in the desired state.
#[derive(Clone, Copy, Debug)]
pub struct Port<'a> {
    pub name: &'a str,
    pub flow_id: &'a str,
}

/// The names of all inputs and outputs in the desired state.
#[derive(Clone, Debug)]
pub struct Names<'a> {
    pub inputs: Vec<&'a str>,
    pub outputs: Vec<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Update {
    /// The input or output uses the new parameters now, or they are the same for it.
    Applied,
    /// It must be closed and opened again.
    Reopen,
}

#[derive(Debug, thiserror::Error)]
pub enum PortError {
    /// An input cannot use the format of the flow.
    #[error("{0}")]
    NotAccepted(String),
    #[error("packet flow: {0}")]
    Flow(#[from] ix_packet_flow::Error),
    #[error("{0}")]
    Failed(String),
}

#[derive(Clone, Copy, Debug)]
enum Direction {
    Input,
    Output,
}

impl Display for Direction {
    fn fmt(&self, formatter: &mut Formatter) -> fmt::Result {
        formatter.write_str(match self {
            Self::Input => "input",
            Self::Output => "output",
        })
    }
}

struct PortFailure {
    direction: Direction,
    name: String,
    /// The number of the attempt that has opened the input or output.
    number: u64,
    error: String,
}

/// Reports that an open input or output cannot continue, from any thread.
#[derive(Clone)]
pub struct Monitor {
    direction: Direction,
    name: String,
    number: u64,
    failures: mpsc::UnboundedSender<PortFailure>,
}

impl Monitor {
    /// The input or output is then dropped and opened again. The others continue. Calls after the first one have
    /// no effect.
    pub fn fail(&self, error: impl Into<String>) {
        let Self { direction, name, number, failures } = self;
        // This only fails when the process ends.
        let _ = failures.send(PortFailure {
            direction: *direction,
            name: name.clone(),
            number: *number,
            error: error.into(),
        });
    }
}
