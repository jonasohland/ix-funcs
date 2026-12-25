use std::{env, path::PathBuf};

fn main() {
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let result = ix_codegen::Build::new(["proto", "../../proto"])
        .extern_package("ix.v1", "::ix_proto::v1")
        .compile(&["video_invert.proto"], &out);
    if let Err(error) = result {
        panic!("{error}");
    }

    // From the build script of ix-processor.
    let libraries = PathBuf::from(env::var("DEP_IX_NATIVE_LIB").unwrap());
    println!("cargo:rustc-link-search=native={}", libraries.display());
    for name in ["ix_video_invert_capi", "ix_video_invert", "ix_av"] {
        println!("cargo:rerun-if-changed={}", libraries.join(format!("lib{name}.a")).display());
        println!("cargo:rustc-link-lib=static={name}");
    }
}
