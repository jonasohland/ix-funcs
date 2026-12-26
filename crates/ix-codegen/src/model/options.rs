use prost_reflect::{Cardinality, DynamicMessage, FieldDescriptor, Kind, MessageDescriptor, ReflectMessage, Value};

use super::{Limits, Scalar};

type Check = Result<(), &'static str>;

pub fn is_native(message: &MessageDescriptor) -> bool {
    option(&message.options(), "native").and_then(|value| value.as_bool()).unwrap_or(false)
}

fn option(options: &DynamicMessage, name: &str) -> Option<Value> {
    let extension = options.descriptor().parent_pool().get_extension_by_name(&format!("ix.{name}"))?;
    options.has_extension(&extension).then(|| options.get_extension(&extension).into_owned())
}

pub struct FieldOptions {
    pub default: Option<String>,
    pub limits: Limits,
    pub max_count: Option<u32>,
    pub max_length: Option<u32>,
}

impl FieldOptions {
    pub fn new(field: &FieldDescriptor) -> Self {
        let options = field.options();
        let number = |name| option(&options, name).and_then(|value| value.as_f64());
        let size = |name| option(&options, name).and_then(|value| value.as_u32());
        Self {
            default: option(&options, "default").and_then(|value| value.as_str().map(str::to_owned)),
            limits: Limits { min: number("min"), max: number("max") },
            max_count: size("max_count"),
            max_length: size("max_length"),
        }
    }

    pub fn check(&self, field: &FieldDescriptor, in_one_of: bool) -> Check {
        if field.is_map() {
            return Err("maps are not supported");
        }
        self.check_presence(field, in_one_of)?;
        self.check_limits(&field.kind())?;
        self.check_length(field)
    }

    fn check_presence(&self, field: &FieldDescriptor, in_one_of: bool) -> Check {
        let repeated = is_repeated(field);
        match (repeated, self.max_count) {
            (true, _) if in_one_of => return Err("repeated fields in a oneof are not supported"),
            (true, None | Some(0)) => return Err("a repeated field needs the option (ix.max_count)"),
            (false, Some(_)) => return Err("(ix.max_count) is only allowed for repeated fields"),
            _ => {}
        }
        let is_message = matches!(field.kind(), Kind::Message(_));
        if !repeated && !in_one_of && !is_message && !field.supports_presence() {
            return Err("a scalar field must be optional, because a missing value cannot be distinguished from 0");
        }
        if self.default.is_some() && (repeated || in_one_of) {
            return Err("(ix.default) is not allowed for repeated fields and in a oneof");
        }
        Ok(())
    }

    fn check_limits(&self, kind: &Kind) -> Check {
        let is_number = Scalar::from_kind(kind).is_some_and(|scalar| scalar != Scalar::Bool);
        if !self.limits.is_empty() && !is_number {
            return Err("(ix.min) and (ix.max) are only allowed for numbers");
        }
        Ok(())
    }

    fn check_length(&self, field: &FieldDescriptor) -> Check {
        if !matches!(field.kind(), Kind::String | Kind::Bytes) {
            return match self.max_length {
                Some(_) => Err("(ix.max_length) is only allowed for string and bytes"),
                None => Ok(()),
            };
        }
        if matches!(self.max_length, None | Some(0)) {
            return Err("the field needs the option (ix.max_length)");
        }
        if is_repeated(field) {
            return Err("repeated string and bytes fields are not supported");
        }
        if self.default.is_some() && field.kind() == Kind::Bytes {
            return Err("(ix.default) is not supported for bytes");
        }
        Ok(())
    }
}

fn is_repeated(field: &FieldDescriptor) -> bool {
    field.cardinality() == Cardinality::Repeated
}
