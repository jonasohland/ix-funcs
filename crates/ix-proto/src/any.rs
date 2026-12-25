use prost::Name;
use prost_types::Any;

use crate::{InvalidField, ToNative};

pub fn unpack<M>(any: Option<&Any>, path: &str) -> Result<(M, M::Native), InvalidField>
where
    M: Name + Default + ToNative,
{
    let any = any.ok_or_else(|| InvalidField::missing(path))?;
    let message: M = any.to_msg().map_err(|error| InvalidField::new(path, error.to_string()))?;
    let native = message.to_native().map_err(|error| error.within(path))?;
    Ok((message, native))
}
