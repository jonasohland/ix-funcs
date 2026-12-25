use heck::ToSnakeCase;

use super::Member;
use crate::{Result, unsupported};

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

/// `ix.video_invert.v1.Config` becomes `ix_video_invert_config`.
pub fn c_name(full_name: &str) -> String {
    let is_version = |part: &&str| {
        part.strip_prefix('v').is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
    };
    let parts: Vec<String> = full_name.split('.').filter(|part| !is_version(part)).map(str::to_snake_case).collect();
    parts.join("_")
}

pub fn check_member_name(full_name: &str, name: &str) -> Result<()> {
    if name != name.to_snake_case() {
        return Err(unsupported(full_name, "the name is not in snake case"));
    }
    if KEYWORDS.contains(&name) {
        return Err(unsupported(full_name, "the name is a keyword in C, C++ or Rust"));
    }
    Ok(())
}

/// Counts and tags are additional members, so their names can be the same as those of fields.
pub fn check_unique(full_name: &str, members: &[Member]) -> Result<()> {
    let mut names: Vec<String> = members.iter().flat_map(struct_members).collect();
    names.sort();
    match names.windows(2).find(|pair| pair[0] == pair[1]) {
        Some(pair) => Err(unsupported(full_name, format!("the struct would have two members {}", pair[0]))),
        None => Ok(()),
    }
}

fn struct_members(member: &Member) -> Vec<String> {
    match member {
        Member::Field(field) if field.has_count() => vec![field.name.clone(), format!("{}_count", field.name)],
        Member::Field(field) => vec![field.name.clone()],
        Member::OneOf { name, fields, .. } => {
            std::iter::once(name).chain(fields.iter().map(|field| &field.name)).cloned().collect()
        }
    }
}
