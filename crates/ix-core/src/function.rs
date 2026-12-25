use ix_proto::{InvalidField, ToNative};
use prost::Name;

use crate::{Result, Setup};

/// The C struct with the parameters of a function.
pub type NativeParams<F> = <<F as MediaFunction>::Params as ToNative>::Native;

/// The parts that are different for each media function.
pub trait MediaFunction: 'static {
    const NAME: &str;
    const VERSION: &str;

    /// The messages from the control plane. They are checked during the conversion to C structs.
    type Config: Name + Default + PartialEq + ToNative + Send;
    type Params: Name + Default + ToNative<Native: Send>;

    /// Checks rules that depend on several fields of the config. It is called before the current
    /// instance is stopped, so an error does not interrupt it. The path starts in the config.
    fn check(_config: &<Self::Config as ToNative>::Native) -> std::result::Result<(), InvalidField> {
        Ok(())
    }

    /// Declares the inputs, outputs and loops.
    fn setup(config: &<Self::Config as ToNative>::Native, setup: &mut Setup<NativeParams<Self>>) -> Result<()>
    where
        Self: Sized;
}
