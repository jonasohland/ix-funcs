//! The parts of a `.proto` file that are converted, with all checks done.

use heck::{ToShoutySnakeCase, ToSnakeCase};
use prost_reflect::{
    Cardinality, DynamicMessage, EnumDescriptor, FieldDescriptor, FileDescriptor, Kind, MessageDescriptor,
    ReflectMessage, Value,
};

use crate::{Files, Result, unsupported};

pub struct File {
    /// Files whose headers are included.
    pub imports: Vec<String>,
    pub enums: Vec<Enum>,
    /// A message comes after the messages that it contains.
    pub messages: Vec<Message>,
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

// The command only writes headers and does not use all members.
#[cfg_attr(not(feature = "build"), allow(dead_code))]
pub enum FieldKind {
    /// The default is an expression that is valid in Rust.
    Scalar {
        ty: Scalar,
        default: Option<String>,
        min: Option<f64>,
        max: Option<f64>,
    },
    Enum {
        values: Vec<i32>,
        default: Option<i32>,
    },
    String {
        max_length: u32,
    },
    Bytes {
        max_length: u32,
    },
    Message {
        name: String,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scalar {
    Bool,
    I32,
    I64,
    U32,
    U64,
    F32,
    F64,
}

impl Scalar {
    pub fn c_name(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::I32 => "int32_t",
            Self::I64 => "int64_t",
            Self::U32 => "uint32_t",
            Self::U64 => "uint64_t",
            Self::F32 => "float",
            Self::F64 => "double",
        }
    }

    /// The limits of an integer type.
    fn range(self) -> Option<(i128, i128)> {
        match self {
            Self::I32 => Some((i32::MIN.into(), i32::MAX.into())),
            Self::I64 => Some((i64::MIN.into(), i64::MAX.into())),
            Self::U32 => Some((0, u32::MAX.into())),
            Self::U64 => Some((0, u64::MAX.into())),
            Self::Bool | Self::F32 | Self::F64 => None,
        }
    }
}

/// Names that cannot be members of a struct in C++, or that prost and bindgen change.
const KEYWORDS: &[&str] = &[
    "abstract",
    "alignas",
    "alignof",
    "and",
    "as",
    "asm",
    "async",
    "auto",
    "await",
    "become",
    "bitand",
    "bitor",
    "bool",
    "box",
    "break",
    "case",
    "catch",
    "char",
    "class",
    "compl",
    "concept",
    "const",
    "consteval",
    "constexpr",
    "constinit",
    "continue",
    "crate",
    "decltype",
    "default",
    "delete",
    "do",
    "double",
    "dyn",
    "else",
    "enum",
    "explicit",
    "export",
    "extern",
    "false",
    "final",
    "float",
    "fn",
    "for",
    "friend",
    "gen",
    "goto",
    "if",
    "impl",
    "in",
    "inline",
    "int",
    "let",
    "long",
    "loop",
    "macro",
    "match",
    "mod",
    "move",
    "mut",
    "mutable",
    "namespace",
    "new",
    "noexcept",
    "not",
    "nullptr",
    "operator",
    "or",
    "override",
    "priv",
    "private",
    "protected",
    "pub",
    "public",
    "ref",
    "register",
    "requires",
    "return",
    "self",
    "short",
    "signed",
    "sizeof",
    "static",
    "struct",
    "super",
    "switch",
    "template",
    "this",
    "throw",
    "trait",
    "true",
    "try",
    "type",
    "typedef",
    "typeid",
    "typename",
    "union",
    "unsafe",
    "unsigned",
    "unsized",
    "use",
    "using",
    "virtual",
    "void",
    "volatile",
    "where",
    "while",
    "xor",
    "yield",
];

fn option(options: &DynamicMessage, name: &str) -> Option<Value> {
    let extension = options.descriptor().parent_pool().get_extension_by_name(&format!("ix.{name}"))?;
    options.has_extension(&extension).then(|| options.get_extension(&extension).into_owned())
}

fn is_native(message: &MessageDescriptor) -> bool {
    option(&message.options(), "native").and_then(|value| value.as_bool()).unwrap_or(false)
}

/// `ix.video_invert.v1.Config` becomes `ix_video_invert_config`.
fn c_name(full_name: &str) -> String {
    let is_version = |part: &&str| {
        part.strip_prefix('v').is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
    };
    let parts: Vec<String> = full_name.split('.').filter(|part| !is_version(part)).map(str::to_snake_case).collect();
    parts.join("_")
}

fn check_member_name(full_name: &str, name: &str) -> Result<()> {
    if name != name.to_snake_case() {
        return Err(unsupported(full_name, "the name is not in snake case"));
    }
    if KEYWORDS.contains(&name) {
        return Err(unsupported(full_name, "the name is a keyword in C, C++ or Rust"));
    }
    Ok(())
}

impl File {
    pub fn new(files: &Files, name: &str) -> Result<Self> {
        let descriptor = files
            .pool
            .get_file_by_name(name)
            .ok_or_else(|| unsupported(name, "the file is not in an include directory"))?;
        let mut file = Self { imports: Vec::new(), enums: Vec::new(), messages: Vec::new() };
        let mut state = State { file: &descriptor, active: Vec::new(), enums: Vec::new() };
        for message in descriptor.messages() {
            file.add_marked(&message, &mut state)?;
        }
        for descriptor in descriptor.enums() {
            // Rust and C++ can also use an enum that is not in a message.
            if descriptor.values().any(|value| value.number() == 0 && value.name().ends_with("_UNSPECIFIED")) {
                file.add_enum(&descriptor, &mut state)?;
            }
        }
        file.imports.sort();
        file.imports.dedup();
        Ok(file)
    }

    fn add_marked(&mut self, message: &MessageDescriptor, state: &mut State) -> Result<()> {
        if is_native(message) {
            self.add_message(message, state)?;
        }
        message.child_messages().try_for_each(|child| self.add_marked(&child, state))
    }

    fn add_message(&mut self, message: &MessageDescriptor, state: &mut State) -> Result<()> {
        let full_name = message.full_name();
        if message.parent_file() != *state.file {
            if !is_native(message) {
                return Err(unsupported(full_name, "the message is in another file and has no option (ix.native)"));
            }
            self.imports.push(message.parent_file().name().into());
            return Ok(());
        }
        if state.active.contains(message) {
            return Err(unsupported(full_name, "recursive messages are not supported"));
        }
        if self.messages.iter().any(|known| known.descriptor == *message) {
            return Ok(());
        }

        state.active.push(message.clone());
        let mut members = Vec::new();
        for field in message.fields().filter(|field| field.containing_oneof().is_none_or(|one| one.is_synthetic())) {
            members.push((field.number(), Member::Field(self.field(&field, false, state)?)));
        }
        for one_of in message.oneofs().filter(|one_of| !one_of.is_synthetic()) {
            check_member_name(one_of.full_name(), one_of.name())?;
            let fields: Vec<Field> =
                one_of.fields().map(|field| self.field(&field, true, state)).collect::<Result<_>>()?;
            let name = format!("{}_{}", c_name(full_name), one_of.name());
            let prefix = name.to_shouty_snake_case();
            let values = fields
                .iter()
                .map(|field| (format!("{prefix}_{}", field.name.to_shouty_snake_case()), field.number as i32))
                .collect();
            let first = fields.iter().map(|field| field.number).min().unwrap_or(0);
            members.push((first, Member::OneOf { name: one_of.name().into(), tag: Enum { name, values }, fields }));
        }
        state.active.pop();

        if members.is_empty() {
            return Err(unsupported(full_name, "a C struct needs at least one member"));
        }
        members.sort_by_key(|(number, _)| *number);
        let members: Vec<Member> = members.into_iter().map(|(_, member)| member).collect();
        check_unique(full_name, &members)?;
        self.messages.push(Message { descriptor: message.clone(), name: c_name(full_name), members });
        Ok(())
    }

    fn add_enum(&mut self, descriptor: &EnumDescriptor, state: &mut State) -> Result<Vec<i32>> {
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

        if descriptor.parent_file() != *state.file {
            self.imports.push(descriptor.parent_file().name().into());
        } else if !state.enums.contains(descriptor) {
            state.enums.push(descriptor.clone());
            // The names of the values in the scope of the enum, so `Pixel` in `ix.v1` has `IX_PIXEL_V210`.
            let scope = full_name.strip_suffix(descriptor.name()).unwrap_or_default().trim_end_matches('.');
            let prefix = c_name(scope).to_shouty_snake_case();
            let values = descriptor
                .values()
                .filter(|value| value.number() != 0)
                .map(|value| (format!("{prefix}_{}", value.name()), value.number()))
                .collect();
            self.enums.push(Enum { name: c_name(full_name), values });
        }
        Ok(numbers)
    }

    fn field(&mut self, field: &FieldDescriptor, in_one_of: bool, state: &mut State) -> Result<Field> {
        let full_name = field.full_name();
        let error = |reason: &str| Err(unsupported(full_name, reason));
        check_member_name(full_name, field.name())?;
        if field.is_map() {
            return error("maps are not supported");
        }

        let options = field.options();
        let default = option(&options, "default").and_then(|value| value.as_str().map(str::to_owned));
        let min = option(&options, "min").and_then(|value| value.as_f64());
        let max = option(&options, "max").and_then(|value| value.as_f64());
        let max_count = option(&options, "max_count").and_then(|value| value.as_u32());
        let max_length = option(&options, "max_length").and_then(|value| value.as_u32());

        let repeated = field.cardinality() == Cardinality::Repeated;
        match (repeated, max_count) {
            (true, None | Some(0)) => return error("a repeated field needs the option (ix.max_count)"),
            (false, Some(_)) => return error("(ix.max_count) is only allowed for repeated fields"),
            _ => {}
        }
        let kind = field.kind();
        if !repeated && !in_one_of && !matches!(kind, Kind::Message(_)) && !field.supports_presence() {
            return error("a scalar field must be optional, because a missing value cannot be distinguished from 0");
        }
        if default.is_some() && (repeated || in_one_of) {
            return error("(ix.default) is not allowed for repeated fields and in a oneof");
        }

        let is_number = scalar(&kind).is_some_and(|scalar| scalar != Scalar::Bool);
        if (min.is_some() || max.is_some()) && !is_number {
            return error("(ix.min) and (ix.max) are only allowed for numbers");
        }
        let has_length = matches!(kind, Kind::String | Kind::Bytes);
        match (has_length, max_length) {
            (true, None | Some(0)) => return error("the field needs the option (ix.max_length)"),
            (false, Some(_)) => return error("(ix.max_length) is only allowed for string and bytes"),
            _ => {}
        }
        if has_length && repeated {
            return error("repeated string and bytes fields are not supported");
        }
        if has_length && default.is_some() {
            return error("(ix.default) is not supported for string and bytes");
        }

        let kind = match &kind {
            Kind::Message(message) => {
                if default.is_some() {
                    return error("(ix.default) is not allowed for a message, its fields have the defaults");
                }
                self.add_message(message, state)?;
                FieldKind::Message { name: c_name(message.full_name()) }
            }
            Kind::Enum(descriptor) => {
                let values = self.add_enum(descriptor, state)?;
                let default = match default {
                    Some(name) => match descriptor.get_value_by_name(&name) {
                        Some(value) if value.number() != 0 => Some(value.number()),
                        _ => return error("the default is not a value of the enum"),
                    },
                    None => None,
                };
                FieldKind::Enum { values, default }
            }
            Kind::String => FieldKind::String { max_length: max_length.unwrap_or_default() },
            Kind::Bytes if in_one_of => return error("bytes in a oneof are not supported"),
            Kind::Bytes => FieldKind::Bytes { max_length: max_length.unwrap_or_default() },
            other => {
                let ty = scalar(other).expect("all other kinds are scalars");
                let default = check_limits(full_name, ty, default, min, max)?;
                FieldKind::Scalar { ty, default, min, max }
            }
        };
        if in_one_of && repeated {
            return error("repeated fields in a oneof are not supported");
        }
        Ok(Field { name: field.name().into(), number: field.number(), kind, max_count })
    }
}

struct State<'a> {
    file: &'a FileDescriptor,
    /// The messages that contain the current one.
    active: Vec<MessageDescriptor>,
    enums: Vec<EnumDescriptor>,
}

fn scalar(kind: &Kind) -> Option<Scalar> {
    match kind {
        Kind::Bool => Some(Scalar::Bool),
        Kind::Int32 | Kind::Sint32 | Kind::Sfixed32 => Some(Scalar::I32),
        Kind::Int64 | Kind::Sint64 | Kind::Sfixed64 => Some(Scalar::I64),
        Kind::Uint32 | Kind::Fixed32 => Some(Scalar::U32),
        Kind::Uint64 | Kind::Fixed64 => Some(Scalar::U64),
        Kind::Float => Some(Scalar::F32),
        Kind::Double => Some(Scalar::F64),
        Kind::String | Kind::Bytes | Kind::Message(_) | Kind::Enum(_) => None,
    }
}

/// Returns the default as an expression in Rust.
fn check_limits(
    full_name: &str,
    ty: Scalar,
    default: Option<String>,
    min: Option<f64>,
    max: Option<f64>,
) -> Result<Option<String>> {
    /// An f64 is exact up to this value.
    const EXACT: f64 = 9_007_199_254_740_992.0;

    let error = |reason: String| Err(unsupported(full_name, reason));
    for limit in [min, max].into_iter().flatten() {
        let valid = match ty.range() {
            Some((low, high)) => {
                limit.fract() == 0.0 && limit.abs() <= EXACT && (low..=high).contains(&(limit as i128))
            }
            None => limit.is_finite(),
        };
        if !valid {
            return error(format!("the limit {limit} is not possible for this type"));
        }
    }
    if let (Some(min), Some(max)) = (min, max)
        && min > max
    {
        return error("(ix.min) is larger than (ix.max)".into());
    }

    let Some(default) = default else { return Ok(None) };
    let (expression, value) = match ty {
        Scalar::Bool => match default.as_str() {
            "true" | "false" => return Ok(Some(default)),
            _ => return error(format!("the default {default} is not true or false")),
        },
        Scalar::F32 | Scalar::F64 => match default.parse::<f64>() {
            Ok(value) if value.is_finite() => (format!("{value:?}"), value),
            _ => return error(format!("the default {default} is not a number")),
        },
        _ => match (default.parse::<i128>(), ty.range()) {
            (Ok(value), Some((low, high))) if (low..=high).contains(&value) => (value.to_string(), value as f64),
            _ => return error(format!("the default {default} is not possible for this type")),
        },
    };
    if min.is_some_and(|min| value < min) || max.is_some_and(|max| value > max) {
        return error(format!("the default {default} is outside of the limits"));
    }
    Ok(Some(expression))
}

/// Counts and tags are additional members, so their names can be the same as those of fields.
fn check_unique(full_name: &str, members: &[Member]) -> Result<()> {
    let mut names = Vec::new();
    for member in members {
        match member {
            Member::Field(field) => {
                names.push(field.name.clone());
                if field.max_count.is_some() || matches!(field.kind, FieldKind::Bytes { .. }) {
                    names.push(format!("{}_count", field.name));
                }
            }
            Member::OneOf { name, fields, .. } => {
                names.push(name.clone());
                names.extend(fields.iter().map(|field| field.name.clone()));
            }
        }
    }
    names.sort();
    match names.windows(2).find(|pair| pair[0] == pair[1]) {
        Some(pair) => Err(unsupported(full_name, format!("the struct would have two members {}", pair[0]))),
        None => Ok(()),
    }
}
