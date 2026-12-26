use std::{env, path::PathBuf};

fn main() {
    ix_codegen::Build::new(["proto", "../../proto"])
        .extern_package("ix.v1", "::ix_proto::v1")
        .compile(&["audio_matrix.proto"]);

    // From the build script of ix-processor.
    let libraries = PathBuf::from(env::var("DEP_IX_NATIVE_LIB").unwrap());
    println!("cargo:rustc-link-search=native={}", libraries.display());
    for name in ["ix_audio_matrix_capi", "ix_audio_matrix", "ix_audio"] {
        println!("cargo:rerun-if-changed={}", libraries.join(format!("lib{name}.a")).display());
        println!("cargo:rustc-link-lib=static={name}");
    }
}
