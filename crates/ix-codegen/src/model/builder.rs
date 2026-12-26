use heck::ToShoutySnakeCase;
use prost_reflect::{EnumDescriptor, FieldDescriptor, FileDescriptor, Kind, MessageDescriptor, OneofDescriptor};

use super::{
    Enum, Field, FieldKind, File, Member, Message, Scalar,
    names::{c_name, check_member_name, check_unique},
    options::{FieldOptions, is_native},
};
use crate::{Result, unsupported};

pub struct Builder {
    descriptor: FileDescriptor,
    file: File,
    /// The messages that contain the current one.
    active: Vec<MessageDescriptor>,
    enums: Vec<EnumDescriptor>,
}

impl Builder {
    pub fn new(descriptor: FileDescriptor) -> Self {
        let file = File { imports: Vec::new(), enums: Vec::new(), messages: Vec::new() };
        Self { descriptor, file, active: Vec::new(), enums: Vec::new() }
    }

    pub fn build(mut self) -> Result<File> {
        let descriptor = self.descriptor.clone();
        for message in descriptor.messages() {
            self.add_marked(&message)?;
        }
        // Rust and C++ can also use an enum that is not in a message.
        for descriptor in descriptor.enums().filter(has_unspecified) {
            self.add_enum(&descriptor)?;
        }
        self.file.imports.sort();
        self.file.imports.dedup();
        Ok(self.file)
    }

    fn add_marked(&mut self, message: &MessageDescriptor) -> Result<()> {
        if is_native(message) {
            self.add_message(message)?;
        }
        message.child_messages().try_for_each(|child| self.add_marked(&child))
    }

    fn add_message(&mut self, message: &MessageDescriptor) -> Result<()> {
        let full_name = message.full_name();
        if message.parent_file() != self.descriptor {
            if !is_native(message) {
                return Err(unsupported(full_name, "the message is in another file and has no option (ix.native)"));
            }
            self.file.imports.push(message.parent_file().name().into());
            return Ok(());
        }
        if self.active.contains(message) {
            return Err(unsupported(full_name, "recursive messages are not supported"));
        }
        if self.file.messages.iter().any(|known| known.descriptor == *message) {
            return Ok(());
        }

        self.active.push(message.clone());
        let members = self.members(message)?;
        self.active.pop();

        if members.is_empty() {
            return Err(unsupported(full_name, "a C struct needs at least one member"));
        }
        check_unique(full_name, &members)?;
        self.file.messages.push(Message { descriptor: message.clone(), name: c_name(full_name), members });
        Ok(())
    }

    fn members(&mut self, message: &MessageDescriptor) -> Result<Vec<Member>> {
        let mut members = Vec::new();
        for field in message.fields().filter(|field| field.containing_oneof().is_none_or(|one| one.is_synthetic())) {
            members.push((field.number(), Member::Field(self.field(&field, false)?)));
        }
        for one_of in message.oneofs().filter(|one_of| !one_of.is_synthetic()) {
            let first = one_of.fields().map(|field| field.number()).min().unwrap_or(0);
            members.push((first, self.one_of(&one_of)?));
        }
        members.sort_by_key(|(number, _)| *number);
        Ok(members.into_iter().map(|(_, member)| member).collect())
    }

    fn one_of(&mut self, one_of: &OneofDescriptor) -> Result<Member> {
        check_member_name(one_of.full_name(), one_of.name())?;
        let fields: Vec<Field> = one_of.fields().map(|field| self.field(&field, true)).collect::<Result<_>>()?;
        let name = format!("{}_{}", c_name(one_of.parent_message().full_name()), one_of.name());
        let prefix = name.to_shouty_snake_case();
        let values = fields
            .iter()
            .map(|field| (format!("{prefix}_{}", field.name.to_shouty_snake_case()), field.number as i32))
            .collect();
        Ok(Member::OneOf { name: one_of.name().into(), tag: Enum { name, values }, fields })
    }

    fn field(&mut self, field: &FieldDescriptor, in_one_of: bool) -> Result<Field> {
        check_member_name(field.full_name(), field.name())?;
        let options = FieldOptions::new(field);
        options.check(field, in_one_of).map_err(|reason| unsupported(field.full_name(), reason))?;
        Ok(Field {
            name: field.name().into(),
            number: field.number(),
            kind: self.field_kind(field, &options, in_one_of)?,
            max_count: options.max_count,
        })
    }

    fn field_kind(&mut self, field: &FieldDescriptor, options: &FieldOptions, in_one_of: bool) -> Result<FieldKind> {
        let error = |reason: &str| unsupported(field.full_name(), reason);
        let default = options.default.as_deref();
        let max_length = options.max_length.unwrap_or_default();
        match &field.kind() {
            Kind::Message(_) if default.is_some() => {
                Err(error("(ix.default) is not allowed for a message, its fields have the defaults"))
            }
            Kind::Message(message) => {
                self.add_message(message)?;
                Ok(FieldKind::Message { name: c_name(message.full_name()) })
            }
            Kind::Enum(descriptor) => {
                let values = self.add_enum(descriptor)?;
                let default = default
                    .map(|name| {
                        enum_default(descriptor, name).ok_or_else(|| error("the default is not a value of the enum"))
                    })
                    .transpose()?;
                Ok(FieldKind::Enum { values, default })
            }
            Kind::String => {
                if let Some(default) = default {
                    check_string_default(default, max_length).map_err(|reason| error(&reason))?;
                }
                Ok(FieldKind::String { max_length, default: default.map(str::to_owned) })
            }
            Kind::Bytes if in_one_of => Err(error("bytes in a oneof are not supported")),
            Kind::Bytes => Ok(FieldKind::Bytes { max_length }),
            kind => {
                let ty = Scalar::from_kind(kind).expect("all other kinds are scalars");
                let limits = options.limits;
                limits.check(ty).map_err(|reason| error(&reason))?;
                let default = default
                    .map(|default| ty.default_expression(default, limits))
                    .transpose()
                    .map_err(|reason| error(&reason))?;
                Ok(FieldKind::Scalar { ty, default, limits })
            }
        }
    }

    fn add_enum(&mut self, descriptor: &EnumDescriptor) -> Result<Vec<i32>> {
        let numbers = enum_numbers(descriptor)?;
        if descriptor.parent_file() != self.descriptor {
            self.file.imports.push(descriptor.parent_file().name().into());
        } else if !self.enums.contains(descriptor) {
            self.enums.push(descriptor.clone());
            self.file.enums.push(new_enum(descriptor));
        }
        Ok(numbers)
    }
}

fn check_string_default(default: &str, max_length: u32) -> std::result::Result<(), String> {
    if default.len() > max_length as usize {
        return Err(format!("the default has {} bytes, the maximum is {max_length}", default.len()));
    }
    if default.contains('\0') {
        return Err("the default contains a 0 character".into());
    }
    Ok(())
}

fn has_unspecified(descriptor: &EnumDescriptor) -> bool {
    descriptor.values().any(|value| value.number() == 0 && value.name().ends_with("_UNSPECIFIED"))
}

fn enum_numbers(descriptor: &EnumDescriptor) -> Result<Vec<i32>> {
    let full_name = descriptor.full_name();
    let zero = descriptor.values().find(|value| value.number() == 0);
    if !zero.is_some_and(|value| value.name().ends_with("_UNSPECIFIED")) {
        return Err(unsupported(full_name, "the value 0 must have a name that ends with _UNSPECIFIED"));
    }
    // Aliases have the same number, so a match must contain the number only once.
    let mut numbers: Vec<i32> = descriptor.values().map(|value| value.number()).filter(|n| *n != 0).collect();
    numbers.sort_unstable();
    numbers.dedup();
    if numbers.is_empty() || numbers[0] < 0 {
        return Err(unsupported(full_name, "the enum needs a value above 0 and no negative values"));
    }
    Ok(numbers)
}

fn enum_default(descriptor: &EnumDescriptor, name: &str) -> Option<i32> {
    descriptor.get_value_by_name(name).map(|value| value.number()).filter(|number| *number != 0)
}

fn new_enum(descriptor: &EnumDescriptor) -> Enum {
    let full_name = descriptor.full_name();
    // The names of the values in the scope of the enum, so `Pixel` in `ix.v1` has `IX_PIXEL_V210`.
    let scope = full_name.strip_suffix(descriptor.name()).unwrap_or_default().trim_end_matches('.');
    let prefix = c_name(scope).to_shouty_snake_case();
    let values = descriptor
        .values()
        .filter(|value| value.number() != 0)
        .map(|value| (format!("{prefix}_{}", value.name()), value.number()))
        .collect();
    Enum { name: c_name(full_name), values }
}
