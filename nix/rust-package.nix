# Builds one binary of the Cargo workspace.
{
  lib,
  makeRustPlatform,
  cargo,
  rustc,
  clang-tools,
  cudaPackages,
  autoAddDriverRunpath,
  mxl-sdk,
  ix-jxs,
  svt-jpeg-xs,
}:

{
  name,
  # The C++ libraries, or null if the package does not link to them.
  ix-native ? null,
  # Workspace directories that the package needs.
  sources ? [
    ../crates
    ../functions
    ../native/include
    ../native/capi/include
    ../proto
  ],
  # Other packages whose tests run in this build.
  tests ? [ ],
}:

let
  # The same compiler and C++ library as for the C++ code.
  rustPlatform = makeRustPlatform {
    inherit cargo rustc;
    stdenv = cudaPackages.backendStdenv;
  };
in
rustPlatform.buildRustPackage {
  pname = name;
  version = "0.1.0";

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions (
      [
        ../.clang-format
        ../Cargo.toml
        ../Cargo.lock
      ]
      ++ map (lib.fileset.fileFilter (
        file:
        file.name == "Cargo.toml"
        || lib.any file.hasExt [
          "rs"
          "h"
          "proto"
        ]
      )) sources
    );
  };

  # Cargo rejects a pattern in the workspace members that matches no directory.
  postPatch = ''
    [ -d functions ] || substituteInPlace Cargo.toml --replace-fail ', "functions/*"' ""
  '';

  cargoLock = {
    lockFile = ../Cargo.lock;
    allowBuiltinFetchGit = true;
  };
  cargoBuildFlags = [ "--package=${name}" ];
  cargoTestFlags = map (package: "--package=${package}") ([ name ] ++ tests);

  nativeBuildInputs = [
    rustPlatform.bindgenHook
    # The build scripts format the generated headers with clang-format.
    clang-tools
    # Adds /run/opengl-driver/lib to the run path, where the container gets libcuda.so.
    autoAddDriverRunpath
  ];

  env = {
    MXL_PREBUILT_DIR = mxl-sdk;
    IX_MXL_LIBRARY = "${mxl-sdk}/lib/libmxl.so";
  }
  // lib.optionalAttrs (ix-native != null) {
    IX_NATIVE_DIR = ix-native;
    IX_JXS_LIB_DIR = "${ix-jxs}/lib";
    IX_SVT_JPEG_XS_LIB_DIR = "${svt-jpeg-xs}/lib";
    IX_CUDA_LIB_DIR = "${lib.getLib cudaPackages.cuda_cudart}/lib";
  };

  disallowedRequisites = [
    cudaPackages.cuda_nvcc
    rustc
  ];

  meta.mainProgram = name;
}
