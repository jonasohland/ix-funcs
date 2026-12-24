# Builds one binary of the Cargo workspace.
{
  lib,
  makeRustPlatform,
  cargo,
  rustc,
  cudaPackages,
  autoAddDriverRunpath,
  mxl-sdk,
  ix-native,
}:

{ name }:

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
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../crates
      ../native/include
      ../native/capi/include
      (lib.fileset.fileFilter (
        file:
        file.name == "Cargo.toml"
        || lib.any file.hasExt [
          "rs"
          "h"
        ]
      ) ../functions)
    ];
  };

  cargoLock = {
    lockFile = ../Cargo.lock;
    allowBuiltinFetchGit = true;
  };
  cargoBuildFlags = [ "--package=${name}" ];
  cargoTestFlags = [
    "--package=${name}"
    "--package=ix-core"
    "--package=ix-processor"
  ];

  nativeBuildInputs = [
    rustPlatform.bindgenHook
    # Adds /run/opengl-driver/lib to the run path, where the container gets libcuda.so.
    autoAddDriverRunpath
  ];

  env = {
    MXL_PREBUILT_DIR = mxl-sdk;
    IX_MXL_LIBRARY = "${mxl-sdk}/lib/libmxl.so";
    IX_NATIVE_DIR = ix-native;
    IX_CUDA_LIB_DIR = "${lib.getLib cudaPackages.cuda_cudart}/lib";
  };

  disallowedRequisites = [
    cudaPackages.cuda_nvcc
    rustc
  ];

  meta.mainProgram = name;
}
