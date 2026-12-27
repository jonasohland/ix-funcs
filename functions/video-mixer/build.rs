use std::{env, path::PathBuf};

fn main() {
    ix_codegen::Build::new(["proto", "../../proto"])
        .extern_package("ix.v1", "::ix_proto::v1")
        .compile(&["video_mixer.proto", "video_mixer_values.proto"]);

    // From the build script of ix-processor.
    let libraries = PathBuf::from(env::var("DEP_IX_NATIVE_LIB").unwrap());
    println!("cargo:rustc-link-search=native={}", libraries.display());
    for name in ["ix_video_mixer_capi", "ix_video_mixer", "ix_av"] {
        println!("cargo:rerun-if-changed={}", libraries.join(format!("lib{name}.a")).display());
        println!("cargo:rustc-link-lib=static={name}");
    }
}
