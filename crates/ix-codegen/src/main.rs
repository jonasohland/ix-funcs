//! Writes the C headers for `.proto` files.
//!
//!     ix-codegen --out <directory> --include <directory>... <file>...

use std::{path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    let mut out = None;
    let mut includes = Vec::new();
    let mut names = Vec::new();
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--out" => out = arguments.next().map(PathBuf::from),
            "--include" => includes.extend(arguments.next().map(PathBuf::from)),
            _ => names.push(argument),
        }
    }
    let (Some(out), false, false) = (out, includes.is_empty(), names.is_empty()) else {
        eprintln!("usage: ix-codegen --out <directory> --include <directory>... <file>...");
        return ExitCode::FAILURE;
    };

    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let result =
        ix_codegen::Files::parse(&includes, &names).and_then(|files| ix_codegen::write_headers(&files, &names, &out));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ix-codegen: {error}");
            ExitCode::FAILURE
        }
    }
}
