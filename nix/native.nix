# Static libraries with all C++ and CUDA code of the repository.
{
  lib,
  cudaPackages,
  cmake,
  ninja,
}:

cudaPackages.backendStdenv.mkDerivation {
  pname = "ix-native";
  version = "0.1.0";

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../CMakeLists.txt
      ../native
      (lib.fileset.fileFilter (
        file:
        file.name == "CMakeLists.txt"
        || lib.any file.hasExt [
          "h"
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
  ];

  buildInputs = [ cudaPackages.cuda_cudart ];

  cmakeFlags = [
    (lib.cmakeFeature "CMAKE_CUDA_ARCHITECTURES" cudaPackages.flags.cmakeCudaArchitecturesString)
  ];
}
