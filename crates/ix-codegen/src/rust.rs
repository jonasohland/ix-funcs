use std::fmt::Display;

use heck::{ToSnakeCase, ToUpperCamelCase};
use prost_reflect::MessageDescriptor;

use crate::{
    Files, Result,
    model::{Enum, Field, FieldKind, File, Limits, Member, Message, Scalar},
};

/// The implementations of `ToNative` for a file. `runtime` is the path of the module with the trait.
pub fn conversions(files: &Files, name: &str, runtime: &str) -> Result<String> {
    let file = File::new(files, name)?;
    let mut writer = Writer { out: String::new(), runtime };
    file.messages.iter().for_each(|message| writer.message(message));
    Ok(writer.out)
}

struct Writer<'a> {
    out: String,
    runtime: &'a str,
}

impl Writer<'_> {
    fn line(&mut self, depth: usize, text: impl Display) {
        self.out.push_str(&format!("{:indent$}{text}\n", "", indent = depth * 4));
    }

    fn message(&mut self, message: &Message) {
        let runtime = self.runtime;
        self.out.push('\n');
        self.line(0, format!("impl {runtime}::ToNative for {} {{", type_path(&message.descriptor)));
        self.line(1, format!("type Native = native::{};\n", message.name));
        self.line(
            1,
            format!("fn to_native(&self) -> ::core::result::Result<Self::Native, {runtime}::InvalidField> {{"),
        );
        self.line(2, "let mut native: Self::Native = unsafe { ::core::mem::zeroed() };");
        let module = module_path(&message.descriptor);
        let mut unions = 0;
        for member in &message.members {
            match member {
                Member::Field(field) => self.field(field),
                Member::OneOf { name, tag, fields } => {
                    unions += 1;
                    let enumeration = format!("{module}::{}", name.to_upper_camel_case());
                    self.one_of(name, &enumeration, &format!("__bindgen_anon_{unions}"), tag, fields);
                }
            }
        }
        self.line(2, "Ok(native)");
        self.line(1, "}");
        self.line(0, "}");
    }

    fn one_of(&mut self, name: &str, enumeration: &str, union: &str, tag: &Enum, fields: &[Field]) {
        self.line(2, format!("match &self.{name} {{"));
        for (field, (_, number)) in fields.iter().zip(&tag.values) {
            let value = self.conversion(field).into_value();
            self.line(3, format!("Some({enumeration}::{}(value)) => {{", field.name.to_upper_camel_case()));
            self.line(4, format!("native.{name} = {number};"));
            self.line(4, format!("native.{union}.{} = {value};", field.name));
            self.line(3, "}");
        }
        self.line(3, format!("None => return Err({}),", self.missing(name)));
        self.line(2, "}");
    }

    fn field(&mut self, field: &Field) {
        let Field { name, kind, max_count, .. } = field;
        let runtime = self.runtime;
        if max_count.is_some() {
            let value = self.conversion(field).into_result();
            self.line(
                2,
                format!(
                    "native.{name}_count = {runtime}::repeated(&self.{name}, &mut native.{name}, {name:?}, |value| {{"
                ),
            );
            self.line(3, value);
            self.line(2, "})?;");
            return;
        }
        match kind {
            FieldKind::Scalar { default, .. } => self.optional(field, default.as_ref()),
            FieldKind::Enum { default, .. } => self.optional(field, default.as_ref()),
            FieldKind::Bytes { .. } => self.line(
                2,
                format!(
                    "native.{name}_count = {runtime}::bytes(self.{name}.as_deref(), &mut native.{name}, {name:?})?;"
                ),
            ),
            FieldKind::Message { .. } => {
                self.line(2, format!("native.{name} = {runtime}::message(self.{name}.as_ref(), {name:?})?;"));
            }
            FieldKind::String { .. } => {
                let value = format!("self.{name}.as_deref().ok_or({})?", self.missing(name));
                self.line(2, format!("native.{name} = {runtime}::string({value}, {name:?})?;"));
            }
        }
    }

    fn optional(&mut self, field: &Field, default: Option<&impl Display>) {
        let name = &field.name;
        let value = match default {
            Some(default) => format!("self.{name}.unwrap_or({default})"),
            None => format!("self.{name}.ok_or({})?", self.missing(name)),
        };
        self.line(2, format!("let value = &{value};"));
        self.line(2, format!("native.{name} = {};", self.conversion(field).into_value()));
    }

    fn missing(&self, name: &str) -> String {
        format!("{}::InvalidField::missing({name:?})", self.runtime)
    }

    fn conversion(&self, field: &Field) -> Conversion {
        let name = &field.name;
        let call = match &field.kind {
            FieldKind::Scalar { ty: Scalar::Bool, .. } => return Conversion::Copy,
            FieldKind::Scalar { limits: Limits { min, max }, .. } => {
                format!("number(*value, {min:?}, {max:?}, {name:?})")
            }
            FieldKind::Enum { values, .. } => format!("enumeration(*value, &{values:?}, {name:?})"),
            FieldKind::String { .. } => format!("string(value, {name:?})"),
            FieldKind::Message { .. } => format!("message(Some(value), {name:?})"),
            FieldKind::Bytes { .. } => unreachable!("bytes are converted by Writer::field"),
        };
        Conversion::Call(format!("{}::{call}", self.runtime))
    }
}

enum Conversion {
    Copy,
    Call(String),
}

impl Conversion {
    fn into_value(self) -> String {
        match self {
            Self::Copy => "*value".into(),
            Self::Call(call) => format!("{call}?"),
        }
    }

    fn into_result(self) -> String {
        match self {
            Self::Copy => "Ok(*value)".into(),
            Self::Call(call) => call,
        }
    }
}

/// The path of the type that prost generates, relative to the module of the package.
fn type_path(message: &MessageDescriptor) -> String {
    match message.parent_message() {
        Some(parent) => format!("{}::{}", module_path(&parent), message.name().to_upper_camel_case()),
        None => message.name().to_upper_camel_case(),
    }
}

/// The path of the module for the types inside of a message.
fn module_path(message: &MessageDescriptor) -> String {
    let module = message.name().to_snake_case();
    match message.parent_message() {
        Some(parent) => format!("{}::{module}", module_path(&parent)),
        None => module,
    }
}
