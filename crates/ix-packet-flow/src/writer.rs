use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

use crate::{
    Config, Error, Result,
    directory::{
        Removal, Temporary, create_data, data_path, definition_path, flow_path, remove_if_unused, remove_locked,
    },
    io_error,
    mapping::Mapping,
};

/// Each attempt fails only if another process creates or removes the same flow at the same time.
const MAX_ATTEMPTS: usize = 10;

/// The only writer of a flow. Dropping it closes and removes the flow.
pub struct Writer {
    mapping: Mapping,
    /// Has the lock.
    data: File,
    domain: PathBuf,
    directory: PathBuf,
}

impl Writer {
    /// Creates a flow. Replaces an existing one if its writer has crashed, and its readers then have to open the
    /// flow again. The definition is JSON text for the readers, which this library does not interpret.
    pub fn create(domain: impl AsRef<Path>, id: &str, definition: &str, config: Config) -> Result<Self> {
        let domain = domain.as_ref();
        let directory = flow_path(domain, id)?;
        if !config.is_valid() {
            return Err(Error::InvalidConfig(config));
        }

        let temporary = Temporary::create(domain)?;
        let path = data_path(temporary.path());
        let data = create_data(temporary.path()).map_err(io_error(&path))?;
        let mapping = Mapping::create(&data, config).map_err(io_error(&path))?;
        let path = definition_path(temporary.path());
        fs::write(&path, definition).map_err(io_error(&path))?;

        for _ in 0..MAX_ATTEMPTS {
            if temporary.publish(&directory)? {
                return Ok(Self { mapping, data, domain: domain.into(), directory });
            }
            if remove_if_unused(domain, &directory)? == Removal::InUse {
                return Err(Error::InUse(id.into()));
            }
        }
        Err(io_error(&directory)(io::ErrorKind::AlreadyExists.into()))
    }

    pub fn config(&self) -> Config {
        self.mapping.config()
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.mapping.close();
        // If this fails, the flow has no lock after this, and the next writer or `remove_unused` removes it.
        let _ = remove_locked(&self.domain, &self.directory, &self.data);
    }
}
