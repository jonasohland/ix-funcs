//! The parts of a `.proto` file that are converted, with all checks done.

mod builder;
mod names;
mod options;
mod scalar;

use prost_reflect::MessageDescriptor;

use self::builder::Builder;
pub use self::scalar::{Limits, Scalar};
use crate::{Files, Result, unsupported};

pub struct File {
    /// Files whose headers are included.
    pub imports: Vec<String>,
    pub enums: Vec<Enum>,
    /// A message comes after the messages that it contains.
    pub messages: Vec<Message>,
}

impl File {
    pub fn new(files: &Files, name: &str) -> Result<Self> {
        let descriptor = files
            .pool
            .get_file_by_name(name)
            .ok_or_else(|| unsupported(name, "the file is not in an include directory"))?;
        Builder::new(descriptor).build()
    }
}

pub struct Enum {
    pub name: String,
    pub values: Vec<(String, i32)>,
}

pub struct Message {
    pub descriptor: MessageDescriptor,
    pub name: String,
    pub members: Vec<Member>,
}

pub enum Member {
    Field(Field),
    OneOf { name: String, tag: Enum, fields: Vec<Field> },
}

pub struct Field {
    pub name: String,
    pub number: u32,
    pub kind: FieldKind,
    /// The maximum number of elements, if the field is repeated.
    pub max_count: Option<u32>,
}

impl Field {
    pub fn has_count(&self) -> bool {
        self.max_count.is_some() || matches!(self.kind, FieldKind::Bytes { .. })
    }
}

// The command only writes headers and does not use all members.
#[cfg_attr(not(feature = "build"), allow(dead_code))]
pub enum FieldKind {
    /// The default is an expression that is valid in Rust.
    Scalar {
        ty: Scalar,
        default: Option<String>,
        limits: Limits,
    },
    Enum {
        values: Vec<i32>,
        default: Option<i32>,
    },
    String {
        max_length: u32,
        default: Option<String>,
    },
    Bytes {
        max_length: u32,
    },
    Message {
        name: String,
    },
}
