use std::{env, path::PathBuf};

fn main() {
    let native = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../native");
    let header = native.join("capi/include/ix/capi.h");
    println!("cargo:rerun-if-changed={}", header.display());
    println!("cargo:rerun-if-changed={}", native.join("include/ix/types.h").display());

    bindgen::builder()
        .header(header.to_string_lossy())
        .clang_arg(format!("-I{}", native.join("include").display()))
        .allowlist_item("(ix|IX)_.*")
        .prepend_enum_name(false)
        .derive_default(true)
        .rust_edition(bindgen::RustEdition::Edition2024)
        .generate()
        .expect("bindgen failed")
        .write_to_file(PathBuf::from(env::var("OUT_DIR").unwrap()).join("capi.rs"))
        .unwrap();

    println!("cargo:rerun-if-env-changed=IX_NATIVE_DIR");
    println!("cargo:rerun-if-env-changed=IX_CUDA_LIB_DIR");
    if let Ok(native) = env::var("IX_NATIVE_DIR") {
        println!("cargo:rustc-link-search=native={native}/lib");
        println!("cargo:rustc-link-lib=static=ix_capi");
        println!("cargo:rustc-link-lib=static=ix_gpu");
        println!("cargo:rustc-link-lib=static=ix_log");
    }
    if let Ok(cuda) = env::var("IX_CUDA_LIB_DIR") {
        println!("cargo:rustc-link-search=native={cuda}");
        println!("cargo:rustc-link-lib=static=cudart_static");
        println!("cargo:rustc-link-lib=stdc++");
    }
}
