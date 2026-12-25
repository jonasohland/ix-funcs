use std::any::TypeId;

use ix_proto::{InvalidField, ToNative};
use prost::Message;

use super::memory::Memory;
use crate::{Error, Result, processor::TableSlot};

pub(crate) struct TableDefinition {
    pub name: String,
    pub(super) row_type: TypeId,
    pub(super) row_size: usize,
    pub(super) row_count: usize,
    /// All rows with their defaults.
    pub(super) defaults: Memory,
    /// Converts an encoded message, whose path is in the second argument, and writes the C struct
    /// to an offset in the memory.
    pub(super) convert: fn(&[u8], &str, &mut Memory, usize) -> Result<(), InvalidField>,
}

impl TableDefinition {
    pub fn new<M>(name: &str, row_count: u32) -> Result<Self>
    where
        M: Message + Default + ToNative<Native: 'static>,
    {
        const { assert!(align_of::<M::Native>() <= align_of::<u64>() && size_of::<M::Native>() > 0) };
        if row_count == 0 {
            return Err(Error::Setup(format!("the table {name} has no rows")));
        }
        let default = M::default().to_native().map_err(|error| {
            Error::Setup(format!("a field in the rows of the table {name} has no default: {error}"))
        })?;
        let (row_size, row_count) = (size_of::<M::Native>(), row_count as usize);
        let mut defaults = Memory::new(row_size * row_count);
        (0..row_count).for_each(|index| defaults.write(index * row_size, default));
        Ok(Self {
            name: name.into(),
            row_type: TypeId::of::<M::Native>(),
            row_size,
            row_count,
            defaults,
            convert: |value, path, memory, offset| {
                let message = M::decode(value).map_err(|error| InvalidField::new(path, error.to_string()))?;
                memory.write(offset, message.to_native().map_err(|error| error.within(path))?);
                Ok(())
            },
        })
    }

    pub fn slot(&self) -> TableSlot {
        TableSlot { name: self.name.clone(), row_size: self.row_size }
    }
}
