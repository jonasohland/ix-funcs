use prost::Name;
use prost_types::Any;

use crate::{InvalidField, ToNative};

pub fn unpack<M>(any: Option<&Any>, path: &str) -> Result<(M, M::Native), InvalidField>
where
    M: Name + Default + ToNative,
{
    let message = message::<M>(any, path)?;
    let native = message.to_native().map_err(|error| error.within(path))?;
    Ok((message, native))
}

/// The same with the struct on the heap, for messages with long lists.
pub fn unpack_boxed<M>(any: Option<&Any>, path: &str) -> Result<(M, Box<M::Native>), InvalidField>
where
    M: Name + Default + ToNative,
{
    let message = message::<M>(any, path)?;
    let native = message.to_boxed_native().map_err(|error| error.within(path))?;
    Ok((message, native))
}

fn message<M: Name + Default>(any: Option<&Any>, path: &str) -> Result<M, InvalidField> {
    let any = any.ok_or_else(|| InvalidField::missing(path))?;
    any.to_msg().map_err(|error| InvalidField::new(path, error.to_string()))
}
