{
  description = "Media functions for a dynamic media facility";

  inputs = {
    mxl.url = "github:jonasohland/mxl/nix/preview/v1.1.1";
    nixpkgs.follows = "mxl/nixpkgs";
    ix-jpeg-xs = {
      url = "git+ssh://git@github.com/jonasohland/ix-jpeg-xs.git";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      mxl,
      ix-jpeg-xs,
    }:
    let
      pkgsFor =
        system:
        import nixpkgs {
          inherit system;
          overlays = [
            mxl.overlays.default
            (_: prev: {
              mxl = prev.mxl.override {
                # The default of MXL is ARMv8.5, which AWS Graviton2 does not have.
                targetArch = if prev.stdenv.hostPlatform.isAarch64 then "armv8.2-a" else null;
              };
            })
          ];
          config = {
            allowUnfreePredicate = (import nixpkgs { inherit system; })._cuda.lib.allowUnfreeCudaPredicate;
            # RTX A5000 and RTX 4000 Ada, and the T4G of the AWS instances with Graviton2.
            cudaCapabilities = nixpkgs.lib.optional (system == "aarch64-linux") "7.5" ++ [
              "8.6"
              "8.9"
            ];
          };
        };

      forAllSystems =
        f:
        nixpkgs.lib.genAttrs [
          "x86_64-linux"
          "aarch64-linux"
        ] (system: f (pkgsFor system));

      image =
        pkgs: package:
        pkgs.dockerTools.streamLayeredImage {
          name = "ix-funcs/${package.pname}";
          config = {
            Entrypoint = [ (pkgs.lib.getExe package) ];
            User = "1000:1000";
          };
        };
    in
    {
      packages = forAllSystems (
        pkgs:
        let
          inherit (pkgs.stdenv.hostPlatform) system;
          mxl-sdk = pkgs.callPackage ./nix/mxl-sdk.nix { };
          rustPackage = pkgs.callPackage ./nix/rust-package.nix { inherit mxl-sdk ix-jxs svt-jpeg-xs; };
          # Built for the same GPUs as the code of this flake.
          ix-jxs = ix-jpeg-xs.packages.${system}.ix-jxs.override { inherit (pkgs) cudaPackages; };
          svt-jpeg-xs = pkgs.callPackage ./nix/svt-jpeg-xs.nix { };
        in
        {
          inherit mxl-sdk svt-jpeg-xs;
          # Built from its own directory only, so that other changes in Rust do not rebuild the C++ code.
          ix-codegen = rustPackage {
            name = "ix-codegen";
            sources = [ ./crates/ix-codegen ];
          };
          ix-native = pkgs.callPackage ./nix/native.nix {
            inherit (self.packages.${system}) ix-codegen;
            inherit ix-jxs svt-jpeg-xs;
          };
          audio-matrix = rustPackage {
            name = "audio-matrix";
            inherit (self.packages.${system}) ix-native;
          };
          audio-matrix-image = image pkgs self.packages.${system}.audio-matrix;
          jpeg-xs-cpu-decoder = rustPackage {
            name = "jpeg-xs-cpu-decoder";
            inherit (self.packages.${system}) ix-native;
          };
          jpeg-xs-cpu-decoder-image = image pkgs self.packages.${system}.jpeg-xs-cpu-decoder;
          jpeg-xs-cpu-encoder = rustPackage {
            name = "jpeg-xs-cpu-encoder";
            inherit (self.packages.${system}) ix-native;
          };
          jpeg-xs-cpu-encoder-image = image pkgs self.packages.${system}.jpeg-xs-cpu-encoder;
          jpeg-xs-decoder = rustPackage {
            name = "jpeg-xs-decoder";
            inherit (self.packages.${system}) ix-native;
          };
          jpeg-xs-decoder-image = image pkgs self.packages.${system}.jpeg-xs-decoder;
          jpeg-xs-encoder = rustPackage {
            name = "jpeg-xs-encoder";
            inherit (self.packages.${system}) ix-native;
          };
          jpeg-xs-encoder-image = image pkgs self.packages.${system}.jpeg-xs-encoder;
          multiviewer = rustPackage {
            name = "multiviewer";
            inherit (self.packages.${system}) ix-native;
          };
          multiviewer-image = image pkgs self.packages.${system}.multiviewer;
          rtp = rustPackage {
            name = "rtp";
            tests = [ "ix-rtp" ];
          };
          rtp-image = image pkgs self.packages.${system}.rtp;
          video-invert = rustPackage {
            name = "video-invert";
            inherit (self.packages.${system}) ix-native;
            tests = [
              "ix-codegen-tests"
              "ix-core"
              "ix-management"
              "ix-packet-flow"
              "ix-processor"
            ];
          };
          video-invert-image = image pkgs self.packages.${system}.video-invert;
          video-lut = rustPackage {
            name = "video-lut";
            inherit (self.packages.${system}) ix-native;
          };
          video-lut-image = image pkgs self.packages.${system}.video-lut;
          video-mixer = rustPackage {
            name = "video-mixer";
            inherit (self.packages.${system}) ix-native;
          };
          video-mixer-image = image pkgs self.packages.${system}.video-mixer;
          video-scale = rustPackage {
            name = "video-scale";
            inherit (self.packages.${system}) ix-native;
          };
          video-scale-image = image pkgs self.packages.${system}.video-scale;
          video-text = rustPackage {
            name = "video-text";
            tests = [ "ix-av" ];
          };
          video-text-image = image pkgs self.packages.${system}.video-text;
          mock-control-plane = rustPackage { name = "mock-control-plane"; };
          mock-control-plane-image = image pkgs self.packages.${system}.mock-control-plane;
          test-pattern = rustPackage { name = "test-pattern"; };
          test-pattern-image = image pkgs self.packages.${system}.test-pattern;
        }
      );

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell.override { stdenv = pkgs.cudaPackages.backendStdenv; } {
          inputsFrom = with self.packages.${pkgs.stdenv.hostPlatform.system}; [
            ix-native
            video-invert
          ];
          packages = [
            pkgs.clippy
            pkgs.rustfmt
          ];
          MXL_PREBUILT_DIR = self.packages.${pkgs.stdenv.hostPlatform.system}.mxl-sdk;
          IX_MXL_LIBRARY = "${self.packages.${pkgs.stdenv.hostPlatform.system}.mxl-sdk}/lib/libmxl.so";
          IX_JXS_LIB_DIR = "${ix-jpeg-xs.packages.${pkgs.stdenv.hostPlatform.system}.ix-jxs}/lib";
          IX_SVT_JPEG_XS_LIB_DIR = "${self.packages.${pkgs.stdenv.hostPlatform.system}.svt-jpeg-xs}/lib";
          IX_CUDA_LIB_DIR = "${pkgs.lib.getLib pkgs.cudaPackages.cuda_cudart}/lib";
        };
      });

      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
