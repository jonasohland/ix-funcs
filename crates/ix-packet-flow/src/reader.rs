use std::{
    fs::{self, File},
    io,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::atomic::Ordering,
};

use crate::{
    Config, Error, Result,
    directory::{data_path, definition_path, flow_path, has_data},
    io_error,
    mapping::Mapping,
};

/// Reads a flow. The writer does not know its readers and does not wait for them.
pub struct Reader {
    mapping: Mapping,
    data: File,
    definition: String,
}

impl Reader {
    pub fn open(domain: impl AsRef<Path>, id: &str) -> Result<Self> {
        let directory = flow_path(domain.as_ref(), id)?;
        let error = |error: io::Error| match error.kind() {
            io::ErrorKind::NotFound => Error::NotFound(id.into()),
            _ => io_error(&directory)(error),
        };
        let data = File::open(data_path(&directory)).map_err(error)?;
        let definition = fs::read_to_string(definition_path(&directory)).map_err(error)?;
        // Otherwise the definition can be from a newer flow than the data.
        if !has_data(&directory, &data).map_err(error)? {
            return Err(Error::NotFound(id.into()));
        }
        let mapping = Mapping::open(&data, false).map_err(error)?.ok_or_else(|| Error::UnknownLayout(id.into()))?;
        Ok(Self { mapping, data, definition })
    }

    pub fn config(&self) -> Config {
        self.mapping.config()
    }

    /// The JSON text from the writer.
    pub fn definition(&self) -> &str {
        &self.definition
    }

    /// Whether the flow was closed or deleted. It has to be opened again to read from a new writer. A crash of
    /// the writer is only detected when another process removes or replaces the flow.
    pub fn is_closed(&self) -> bool {
        self.mapping.state().closed.load(Ordering::Acquire) != 0
            || self.data.metadata().is_ok_and(|metadata| metadata.nlink() == 0)
    }
}
