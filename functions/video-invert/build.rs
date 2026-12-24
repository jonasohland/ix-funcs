use std::{env, path::PathBuf};

fn main() {
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let result = ix_codegen::Build::new(["proto", "../../proto"])
        .extern_package("ix.v1", "::ix_proto::v1")
        .compile(&["video_invert.proto"], &out);
    if let Err(error) = result {
        panic!("{error}");
    }

    println!("cargo:rerun-if-env-changed=IX_NATIVE_DIR");
    if let Ok(native) = env::var("IX_NATIVE_DIR") {
        println!("cargo:rustc-link-search=native={native}/lib");
        println!("cargo:rustc-link-lib=static=ix_video_invert_capi");
        println!("cargo:rustc-link-lib=static=ix_video_invert");
        println!("cargo:rustc-link-lib=static=ix_av");
    }
}
