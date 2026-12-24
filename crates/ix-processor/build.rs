use std::{env, path::PathBuf};

fn main() {
    let include = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../native/include");
    let header = include.join("ix/api.h");
    println!("cargo:rerun-if-changed={}", header.display());

    bindgen::builder()
        .header(header.to_string_lossy())
        .allowlist_item("(ix|IX)_.*")
        .prepend_enum_name(false)
        .derive_default(true)
        .rust_edition(bindgen::RustEdition::Edition2024)
        .generate()
        .expect("bindgen failed")
        .write_to_file(PathBuf::from(env::var("OUT_DIR").unwrap()).join("api.rs"))
        .unwrap();

    println!("cargo:rerun-if-env-changed=IX_NATIVE_DIR");
    println!("cargo:rerun-if-env-changed=IX_CUDA_LIB_DIR");
    if let Ok(native) = env::var("IX_NATIVE_DIR") {
        println!("cargo:rustc-link-search=native={native}/lib");
        println!("cargo:rustc-link-lib=static=ix_gpu");
    }
    if let Ok(cuda) = env::var("IX_CUDA_LIB_DIR") {
        println!("cargo:rustc-link-search=native={cuda}");
        println!("cargo:rustc-link-lib=static=cudart_static");
        println!("cargo:rustc-link-lib=stdc++");
    }
}
