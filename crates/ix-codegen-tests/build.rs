fn main() {
    ix_codegen::Build::new(["proto", "../../proto"])
        .extern_package("ix.v1", "::ix_proto::v1")
        .compile(&["multiviewer.proto"]);
}
