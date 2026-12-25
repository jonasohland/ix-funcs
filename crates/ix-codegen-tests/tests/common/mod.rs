use std::{
    path::Path,
    sync::atomic::{AtomicU32, Ordering},
};

use ix_codegen::{Files, header};

/// Generates a header for a file with these definitions.
pub fn generate(definitions: &str) -> Result<String, String> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let directory = std::env::temp_dir().join(format!("ix-codegen-{}-{count}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let text = format!(
        "syntax = \"proto3\";\npackage ix.test.v1;\nimport \"ix/options.proto\";\nimport \"ix/v1/media.proto\";\n{definitions}"
    );
    std::fs::write(directory.join("test.proto"), text).unwrap();
    let includes = [directory.as_path(), Path::new("../../proto")];
    let result = Files::parse(&includes, &["test.proto"]).and_then(|files| header(&files, "test.proto"));
    std::fs::remove_dir_all(&directory).unwrap();
    result.map_err(|error| error.to_string())
}
