use std::{env, path::PathBuf};

fn main() {
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let header = root.join("processor/capi/video_invert.h");
    let native = root.join("../../native");
    println!("cargo:rerun-if-changed={}", header.display());
    println!("cargo:rerun-if-changed={}", root.join("processor/types.h").display());

    bindgen::builder()
        .header(header.to_string_lossy())
        .clang_arg(format!("-I{}", native.join("include").display()))
        .clang_arg(format!("-I{}", native.join("capi/include").display()))
        .allowlist_item("ix_video_invert.*")
        .allowlist_recursively(false)
        .raw_line("use ::ix_processor::ffi::*;")
        .rust_edition(bindgen::RustEdition::Edition2024)
        .generate()
        .expect("bindgen failed")
        .write_to_file(PathBuf::from(env::var("OUT_DIR").unwrap()).join("processor.rs"))
        .unwrap();

    println!("cargo:rerun-if-env-changed=IX_NATIVE_DIR");
    if let Ok(native) = env::var("IX_NATIVE_DIR") {
        println!("cargo:rustc-link-search=native={native}/lib");
        println!("cargo:rustc-link-lib=static=ix_video_invert_capi");
        println!("cargo:rustc-link-lib=static=ix_video_invert");
        println!("cargo:rustc-link-lib=static=ix_av");
    }
}
