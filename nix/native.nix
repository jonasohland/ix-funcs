# Static libraries with all C++ and CUDA code of the repository.
{
  lib,
  clang-tools,
  cudaPackages,
  cmake,
  ninja,
  ix-codegen,
  ix-jxs,
  svt-jpeg-xs,
}:

cudaPackages.backendStdenv.mkDerivation {
  pname = "ix-native";
  version = "0.1.0";

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../.clang-format
      ../CMakeLists.txt
      ../cmake
      ../proto
      ../native
      (lib.fileset.fileFilter (
        file:
        file.name == "CMakeLists.txt"
        || lib.any file.hasExt [
          "h"
          "proto"
          "hpp"
          "cpp"
          "cu"
          "cuh"
        ]
      ) ../functions)
    ];
  };

  nativeBuildInputs = [
    cmake
    ninja
    cudaPackages.cuda_nvcc
    ix-codegen
    # ix-codegen formats the headers with clang-format.
    clang-tools
  ];

  buildInputs = [
    cudaPackages.cuda_cudart
    ix-jxs
    svt-jpeg-xs
  ];

  cmakeFlags = [
    (lib.cmakeFeature "CMAKE_CUDA_ARCHITECTURES" cudaPackages.flags.cmakeCudaArchitecturesString)
  ];
}
