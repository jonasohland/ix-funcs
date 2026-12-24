use std::path::PathBuf;

fn main() {
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let result =
        ix_codegen::Build::new(["../../proto"]).runtime("crate::convert").compile(&["ix/v1/media.proto"], &out);
    if let Err(error) = result {
        panic!("{error}");
    }
}
