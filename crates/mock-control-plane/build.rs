//! Embeds the definitions of all messages, so that a state can be written as JSON.

use std::{
    error::Error,
    path::{Path, PathBuf},
};

fn main() -> Result<(), Box<dyn Error>> {
    let mut includes = vec![PathBuf::from("../../proto"), PathBuf::from("../ix-testing/proto")];
    for entry in std::fs::read_dir("../../functions")? {
        let directory = entry?.path().join("proto");
        if directory.is_dir() {
            includes.push(directory);
        }
    }
    println!("cargo:rerun-if-changed=../../functions");
    let mut files = vec![PathBuf::from("ix/control/v1/control.proto")];
    for include in &includes {
        println!("cargo:rerun-if-changed={}", include.display());
        if include != Path::new("../../proto") {
            for entry in std::fs::read_dir(include)? {
                files.push(entry?.file_name().into());
            }
        }
    }
    let mut compiler = protox::Compiler::new(&includes)?;
    compiler.include_imports(true).open_files(&files)?;
    let out = PathBuf::from(std::env::var("OUT_DIR")?).join("descriptors.bin");
    std::fs::write(out, compiler.encode_file_descriptor_set())?;
    Ok(())
}
