//! The interface for build scripts.

use std::path::{Path, PathBuf};

use bindgen::callbacks::{DeriveTrait, ImplementsTrait, ParseCallbacks};

use crate::{Error, Files, Result, header_path, rust, write, write_headers};

/// Generates the Rust code for `.proto` files. For each package, the result is one file with the
/// prost messages, the C structs in the module `native`, and the conversions between them.
pub struct Build {
    includes: Vec<PathBuf>,
    externs: Vec<(String, String)>,
    runtime: String,
}

impl Build {
    pub fn new(includes: impl IntoIterator<Item = impl Into<PathBuf>>) -> Self {
        Self {
            includes: includes.into_iter().map(Into::into).collect(),
            externs: Vec::new(),
            runtime: "::ix_proto::convert".into(),
        }
    }

    /// Uses the Rust module at `path` for a package that another crate has generated.
    pub fn extern_package(mut self, package: &str, path: &str) -> Self {
        self.externs.push((package.into(), path.into()));
        self
    }

    /// The module with `ToNative` and the functions for the conversions.
    pub fn runtime(mut self, path: &str) -> Self {
        self.runtime = path.into();
        self
    }

    /// Writes `<package>.rs` to `OUT_DIR`. The files must have different packages. Panics if this fails.
    pub fn compile(self, names: &[&str]) {
        let directory = std::env::var_os("OUT_DIR").expect("OUT_DIR is only set for build scripts");
        if let Err(error) = self.generate(names, Path::new(&directory)) {
            panic!("{error}");
        }
    }

    fn generate(&self, names: &[&str], directory: &Path) -> Result<()> {
        for include in &self.includes {
            println!("cargo:rerun-if-changed={}", include.display());
        }
        let files = Files::parse(&self.includes, names)?;

        let headers = directory.join("include");
        Self::generate_headers(&files, &headers)?;
        self.generate_messages(&files, directory)?;
        names.iter().try_for_each(|name| self.append_native(&files, name, &headers, directory))
    }

    /// Writes the C headers of all files, because bindgen also reads the imported ones.
    fn generate_headers(files: &Files, headers: &Path) -> Result<()> {
        let names = files.set.file.iter().map(|file| file.name());
        let own: Vec<&str> = names.filter(|name| !name.starts_with("google/protobuf/")).collect();
        write_headers(files, &own, headers)
    }

    fn generate_messages(&self, files: &Files, directory: &Path) -> Result<()> {
        let mut config = prost_build::Config::new();
        config.out_dir(directory).enable_type_names();
        for (package, path) in &self.externs {
            config.extern_path(format!(".{package}"), path);
        }
        // prost needs the imported messages too, but does not generate external ones.
        config.compile_fds(files.set.clone()).map_err(|error| Error::Io(directory.into(), error))
    }

    fn append_native(&self, files: &Files, name: &str, headers: &Path, directory: &Path) -> Result<()> {
        let descriptor = files.pool.get_file_by_name(name).expect("the file was parsed");
        let path = directory.join(format!("{}.rs", descriptor.package_name()));
        let messages = std::fs::read_to_string(&path).map_err(|error| Error::Io(path.clone(), error))?;
        let native = self.bindings(headers, name)?;
        let conversions = rust::conversions(files, name, &self.runtime)?;
        write(
            &path,
            &format!(
                "{messages}\n#[allow(dead_code, non_camel_case_types, non_upper_case_globals, clippy::all)]\n\
                 pub mod native {{\n{native}}}\n{conversions}"
            ),
        )
    }

    fn bindings(&self, headers: &Path, name: &str) -> Result<String> {
        let header = headers.join(header_path(name));
        let mut builder = bindgen::builder()
            .header(header.to_string_lossy())
            .clang_arg(format!("-I{}", headers.display()))
            .allowlist_file(regex_escape(&header.to_string_lossy()))
            .allowlist_recursively(false)
            .prepend_enum_name(false)
            .parse_callbacks(Box::new(ImportedTypes))
            .rust_edition(bindgen::RustEdition::Edition2024);
        for (_, path) in &self.externs {
            builder = builder.raw_line(format!("#[allow(unused_imports)]\nuse {path}::native::*;"));
        }
        builder.generate().map(|bindings| bindings.to_string()).map_err(|error| Error::Bindgen(error.to_string()))
    }
}

/// Bindgen does not know the types from imported headers. All generated structs are `Copy`.
#[derive(Debug)]
struct ImportedTypes;

impl ParseCallbacks for ImportedTypes {
    fn blocklisted_type_implements_trait(&self, _: &str, derive: DeriveTrait) -> Option<ImplementsTrait> {
        (derive == DeriveTrait::Copy).then_some(ImplementsTrait::Yes)
    }
}

fn regex_escape(text: &str) -> String {
    text.chars().flat_map(|c| (!c.is_alphanumeric()).then_some('\\').into_iter().chain([c])).collect()
}
