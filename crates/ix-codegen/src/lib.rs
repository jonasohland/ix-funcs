//! Generates C structs from protobuf messages, and the Rust code that converts the messages to them.
//!
//! Messages with the option `(ix.native)` are converted. See `docs/c-api.md` for the rules.

#[cfg(feature = "build")]
mod build;
mod header;
mod model;
#[cfg(feature = "build")]
mod rust;

use std::path::{Path, PathBuf};

use prost_reflect::DescriptorPool;

#[cfg(feature = "build")]
pub use build::Build;
pub use header::header;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Protobuf(#[from] protox::Error),
    #[error("{0}")]
    Descriptor(#[from] prost_reflect::DescriptorError),
    /// A definition that cannot be converted to a C struct.
    #[error("{name}: {reason}")]
    Unsupported { name: String, reason: String },
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error("bindgen: {0}")]
    Bindgen(String),
}

pub type Result<T> = std::result::Result<T, Error>;

fn unsupported(name: &str, reason: impl Into<String>) -> Error {
    Error::Unsupported { name: name.into(), reason: reason.into() }
}

/// The parsed files with all their imports.
pub struct Files {
    pool: DescriptorPool,
    #[cfg(feature = "build")]
    set: protox::prost_reflect::prost_types::FileDescriptorSet,
}

impl Files {
    pub fn parse(includes: &[impl AsRef<Path>], files: &[impl AsRef<Path>]) -> Result<Self> {
        let mut compiler = protox::Compiler::new(includes)?;
        compiler.include_imports(true).open_files(files)?;
        Ok(Self {
            pool: DescriptorPool::decode(compiler.encode_file_descriptor_set().as_slice())?,
            #[cfg(feature = "build")]
            set: compiler.file_descriptor_set(),
        })
    }
}

/// The path of the C header for a `.proto` file.
pub fn header_path(proto: &str) -> String {
    format!("{}.native.h", proto.strip_suffix(".proto").unwrap_or(proto))
}

fn write(path: &Path, content: &str) -> Result<()> {
    let error = |error| Error::Io(path.into(), error);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(error)?;
    }
    std::fs::write(path, content).map_err(error)
}

/// Writes the C header for each file to the directory.
pub fn write_headers(files: &Files, names: &[&str], directory: &Path) -> Result<()> {
    names.iter().try_for_each(|name| write(&directory.join(header_path(name)), &header(files, name)?))
}
