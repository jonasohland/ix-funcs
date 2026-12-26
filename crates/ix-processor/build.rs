use std::{
    env,
    path::{Path, PathBuf},
};

fn main() {
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("../..").canonicalize().unwrap();
    generate(&root.join("native"));
    link(&root);
}

fn generate(native: &Path) {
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
}

/// Missing libraries are only an error when a program is built, so that `cargo check` works without them.
fn link(root: &Path) {
    println!("cargo:rerun-if-env-changed=IX_NATIVE_DIR");
    let profile = env::var("PROFILE").unwrap();
    let libraries = match env::var("IX_NATIVE_DIR") {
        Ok(directory) => PathBuf::from(directory).join("lib"),
        Err(_) => root.join("build").join(&profile).join("lib"),
    };
    // The build scripts of the functions get this as DEP_IX_NATIVE_LIB.
    println!("cargo:lib={}", libraries.display());
    println!("cargo:rustc-link-search=native={}", libraries.display());
    let gpu = env::var_os("CARGO_FEATURE_GPU").is_some();
    let names: &[_] = if gpu { &["ix_capi_gpu", "ix_gpu", "ix_capi", "ix_log"] } else { &["ix_capi", "ix_log"] };
    for name in names {
        println!("cargo:rerun-if-changed={}", libraries.join(format!("lib{name}.a")).display());
        println!("cargo:rustc-link-lib=static={name}");
    }
    if !libraries.join("libix_capi.a").exists() {
        println!(
            "cargo:warning=The C++ libraries are not in {}. Build them with: cmake --workflow --preset {profile}",
            libraries.display()
        );
    }
    if gpu {
        link_cuda();
    }
    println!("cargo:rustc-link-lib=stdc++");
}

fn link_cuda() {
    println!("cargo:rerun-if-env-changed=IX_CUDA_LIB_DIR");
    match env::var("IX_CUDA_LIB_DIR") {
        Ok(cuda) => println!("cargo:rustc-link-search=native={cuda}"),
        Err(_) => println!("cargo:warning=IX_CUDA_LIB_DIR is not set. The Nix shell sets it."),
    }
    println!("cargo:rustc-link-lib=static=cudart_static");
}
