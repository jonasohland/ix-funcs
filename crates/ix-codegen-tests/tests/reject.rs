//! Definitions that must fail in the build.

mod common;

use common::generate;

/// The error for a marked message with one field.
fn field(field: &str) -> String {
    let message = format!("message M {{ option (ix.native) = true; {field} }}\nenum E {{ E_A = 0; E_B = 1; }}");
    generate(&message).expect_err(field)
}

#[test]
fn rejects_fields_that_have_no_c_type() {
    for (definition, reason) in [
        ("uint32 a = 1;", "a scalar field must be optional"),
        ("map<string, uint32> a = 1;", "maps are not supported"),
        ("repeated uint32 a = 1;", "needs the option (ix.max_count)"),
        ("optional uint32 a = 1 [(ix.max_count) = 2];", "only allowed for repeated fields"),
        ("optional string a = 1;", "needs the option (ix.max_length)"),
        ("repeated string a = 1 [(ix.max_count) = 2, (ix.max_length) = 2];", "are not supported"),
        ("optional E a = 1;", "must have a name that ends with _UNSPECIFIED"),
        ("optional uint32 class = 1;", "is a keyword"),
        ("optional uint32 aB = 1;", "not in snake case"),
        ("M a = 1;", "recursive messages are not supported"),
        ("oneof a { bytes b = 1 [(ix.max_length) = 2]; }", "bytes in a oneof are not supported"),
        ("", "at least one member"),
        ("optional uint32 a_count = 1; repeated uint32 a = 2 [(ix.max_count) = 2];", "two members a_count"),
    ] {
        let error = field(definition);
        assert!(error.contains(reason), "{definition}: {error}");
    }
}

#[test]
fn rejects_wrong_options() {
    for (definition, reason) in [
        ("optional uint32 a = 1 [(ix.default) = \"-1\"];", "not possible for this type"),
        ("optional uint32 a = 1 [(ix.default) = \"5\", (ix.max) = 4];", "outside of the limits"),
        ("optional uint32 a = 1 [(ix.max) = 1.5];", "the limit 1.5 is not possible"),
        ("optional uint32 a = 1 [(ix.min) = -1];", "the limit -1 is not possible"),
        ("optional uint32 a = 1 [(ix.min) = 3, (ix.max) = 2];", "is larger than"),
        ("optional bool a = 1 [(ix.default) = \"1\"];", "not true or false"),
        ("optional bool a = 1 [(ix.max) = 1];", "only allowed for numbers"),
        ("optional float a = 1 [(ix.default) = \"nan\"];", "is not a number"),
        ("optional ix.v1.Pixel a = 1 [(ix.default) = \"PIXEL_X\"];", "not a value of the enum"),
        ("optional ix.v1.Pixel a = 1 [(ix.default) = \"PIXEL_UNSPECIFIED\"];", "not a value of the enum"),
        ("optional string a = 1 [(ix.default) = \"abc\", (ix.max_length) = 2];", "has 3 bytes, the maximum is 2"),
        ("optional string a = 1 [(ix.default) = \"a\\0b\", (ix.max_length) = 9];", "contains a 0 character"),
        ("optional bytes a = 1 [(ix.default) = \"a\", (ix.max_length) = 2];", "not supported for bytes"),
        ("ix.v1.VideoFormat a = 1 [(ix.default) = \"1\"];", "not allowed for a message"),
    ] {
        let error = field(definition);
        assert!(error.contains(reason), "{definition}: {error}");
    }
}
