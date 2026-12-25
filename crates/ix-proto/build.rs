fn main() {
    ix_codegen::Build::new(["../../proto"]).runtime("crate::convert").compile(&["ix/v1/media.proto"]);
}
