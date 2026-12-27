fn main() {
    ix_codegen::Build::new(["../../proto"]).compile(&["ix/av/v1/glyph_atlas.proto"]);
}
