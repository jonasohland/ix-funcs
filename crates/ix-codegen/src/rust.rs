use std::fmt::Write;

use heck::{ToSnakeCase, ToUpperCamelCase};
use prost_reflect::MessageDescriptor;

use crate::{
    Files, Result,
    model::{Field, FieldKind, File, Member, Scalar},
};

/// The implementations of `ToNative` for a file. `runtime` is the path of the module with the trait.
pub fn conversions(files: &Files, name: &str, runtime: &str) -> Result<String> {
    let file = File::new(files, name)?;
    let mut out = String::new();
    for message in &file.messages {
        let _ = write!(
            out,
            "\nimpl {runtime}::ToNative for {} {{\n    type Native = native::{};\n\n    \
             fn to_native(&self) -> ::core::result::Result<Self::Native, {runtime}::InvalidField> {{\n        \
             let mut native: Self::Native = unsafe {{ ::core::mem::zeroed() }};\n",
            type_path(&message.descriptor),
            message.name,
        );
        let mut unions = 0;
        for member in &message.members {
            match member {
                Member::Field(field) => write_field(&mut out, field, runtime),
                Member::OneOf { name, tag, fields } => {
                    unions += 1;
                    let module = module_path(&message.descriptor);
                    let _ = writeln!(out, "        match &self.{name} {{");
                    for (field, (_, number)) in fields.iter().zip(&tag.values) {
                        let variant = field.name.to_upper_camel_case();
                        let value = convert(field, "value", runtime);
                        let _ = writeln!(
                            out,
                            "            Some({module}::{}::{variant}(value)) => {{\n                \
                             native.{name} = {number};\n                \
                             native.__bindgen_anon_{unions}.{} = {value};\n            }}",
                            name.to_upper_camel_case(),
                            field.name,
                        );
                    }
                    let _ = writeln!(
                        out,
                        "            None => return Err({runtime}::InvalidField::missing({name:?})),\n        }}"
                    );
                }
            }
        }
        out.push_str("        Ok(native)\n    }\n}\n");
    }
    Ok(out)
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

fn write_field(out: &mut String, field: &Field, runtime: &str) {
    let name = &field.name;
    let _ = match (&field.kind, field.max_count) {
        (FieldKind::Bytes { .. }, _) => writeln!(
            out,
            "        native.{name}_count = {runtime}::bytes(self.{name}.as_deref(), &mut native.{name}, {name:?})?;"
        ),
        (_, Some(_)) => writeln!(
            out,
            "        native.{name}_count = {runtime}::repeated(&self.{name}, &mut native.{name}, {name:?}, |value| {{\n            \
             {}\n        }})?;",
            as_result(convert(field, "value", runtime))
        ),
        (FieldKind::Message { .. }, None) => {
            writeln!(out, "        native.{name} = {runtime}::message(self.{name}.as_ref(), {name:?})?;")
        }
        (FieldKind::String { .. }, None) => writeln!(
            out,
            "        native.{name} = {runtime}::string(self.{name}.as_deref().ok_or({runtime}::InvalidField::missing({name:?}))?, {name:?})?;"
        ),
        (FieldKind::Scalar { default, .. }, None) => write_scalar(out, field, default.clone(), runtime),
        (FieldKind::Enum { default, .. }, None) => {
            write_scalar(out, field, default.map(|value| value.to_string()), runtime)
        }
    };
}

fn write_scalar(out: &mut String, field: &Field, default: Option<String>, runtime: &str) -> std::fmt::Result {
    let name = &field.name;
    let value = match default {
        Some(default) => format!("self.{name}.unwrap_or({default})"),
        None => format!("self.{name}.ok_or({runtime}::InvalidField::missing({name:?}))?"),
    };
    writeln!(out, "        let value = &{value};\n        native.{name} = {};", convert(field, "value", runtime))
}

/// Changes an expression from `convert` to one that returns a `Result`.
fn as_result(expression: String) -> String {
    match expression.strip_suffix('?') {
        Some(result) => result.into(),
        None => format!("Ok({expression})"),
    }
}

/// An expression that converts a reference to one value.
fn convert(field: &Field, value: &str, runtime: &str) -> String {
    let name = &field.name;
    match &field.kind {
        FieldKind::Scalar { ty: Scalar::Bool, .. } => format!("*{value}"),
        FieldKind::Scalar { min, max, .. } => {
            let limit = |limit: &Option<f64>| match limit {
                Some(limit) => format!("Some({limit:?})"),
                None => "None".into(),
            };
            format!("{runtime}::number(*{value}, {}, {}, {name:?})?", limit(min), limit(max))
        }
        FieldKind::Enum { values, .. } => {
            let values: Vec<String> = values.iter().map(i32::to_string).collect();
            format!("{runtime}::enumeration(*{value}, &[{}], {name:?})?", values.join(", "))
        }
        FieldKind::String { .. } => format!("{runtime}::string({value}, {name:?})?"),
        FieldKind::Message { .. } => format!("{runtime}::message(Some({value}), {name:?})?"),
        FieldKind::Bytes { .. } => unreachable!("bytes are converted by write_field"),
    }
}
