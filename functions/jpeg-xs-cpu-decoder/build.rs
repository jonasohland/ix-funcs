use std::{env, path::PathBuf};

fn main() {
    ix_codegen::Build::new(["proto", "../../proto"])
        .extern_package("ix.v1", "::ix_proto::v1")
        .compile(&["jpeg_xs_cpu_decoder.proto"]);

    // From the build script of ix-processor.
    let libraries = PathBuf::from(env::var("DEP_IX_NATIVE_LIB").unwrap());
    println!("cargo:rustc-link-search=native={}", libraries.display());
    for name in ["ix_jpeg_xs_cpu_decoder_capi", "ix_jpeg_xs_cpu_decoder", "ix_svt_jpeg_xs", "ix_video"] {
        println!("cargo:rerun-if-changed={}", libraries.join(format!("lib{name}.a")).display());
        println!("cargo:rustc-link-lib=static={name}");
    }

    println!("cargo:rerun-if-env-changed=IX_SVT_JPEG_XS_LIB_DIR");
    match env::var("IX_SVT_JPEG_XS_LIB_DIR") {
        Ok(svt) => println!("cargo:rustc-link-search=native={svt}"),
        Err(_) => println!("cargo:warning=IX_SVT_JPEG_XS_LIB_DIR is not set. The Nix shell sets it."),
    }
    println!("cargo:rustc-link-lib=static=SvtJpegxs");
}
