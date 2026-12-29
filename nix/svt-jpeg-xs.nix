# The JPEG XS codec for the CPU, as a static library.
{
  lib,
  cudaPackages,
  fetchFromGitHub,
  cmake,
  ninja,
  nasm,
}:

# The same compiler as for the C++ code of the repository.
cudaPackages.backendStdenv.mkDerivation (finalAttrs: {
  pname = "svt-jpeg-xs";
  version = "0.10.0";

  src = fetchFromGitHub {
    owner = "OpenVisualCloud";
    repo = "SVT-JPEG-XS";
    # The commit of the tag v0.10.0.
    rev = "01bc7cc7123d2e4a3e330632fabec873f3cee62b";
    hash = "sha256-WwWvC9M3WruJ2Iw8jUadw6syGu+INf+9a+yJ3viW8Jk=";
  };

  nativeBuildInputs = [
    cmake
    ninja
  ]
  ++ lib.optional cudaPackages.backendStdenv.hostPlatform.isx86_64 nasm;

  cmakeFlags = [
    (lib.cmakeBool "BUILD_SHARED_LIBS" false)
    (lib.cmakeBool "BUILD_APPS" false)
    # The archive would only have GCC bytecode, which the linker of Cargo cannot use.
    (lib.cmakeBool "JPEGXS_LTO" false)
  ];

  meta = {
    description = "JPEG XS encoder and decoder for the CPU";
    homepage = "https://github.com/OpenVisualCloud/SVT-JPEG-XS";
    license = lib.licenses.bsd2Patent;
  };
})
