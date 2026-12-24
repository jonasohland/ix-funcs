{
  description = "Media functions for a dynamic media facility";

  inputs = {
    mxl.url = "github:jonasohland/mxl/nix/preview/v1.1.1";
    nixpkgs.follows = "mxl/nixpkgs";
  };

  outputs =
    {
      self,
      nixpkgs,
      mxl,
    }:
    let
      pkgsFor =
        system:
        import nixpkgs {
          inherit system;
          overlays = [ mxl.overlays.default ];
          config = {
            allowUnfreePredicate = (import nixpkgs { inherit system; })._cuda.lib.allowUnfreeCudaPredicate;
            # RTX A5000 and RTX 4000 Ada.
            cudaCapabilities = [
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
      packages = forAllSystems (pkgs: rec {
        mxl-sdk = pkgs.callPackage ./nix/mxl-sdk.nix { };
        ix-native = pkgs.callPackage ./nix/native.nix { };
        video-invert = pkgs.callPackage ./nix/rust-package.nix { inherit mxl-sdk ix-native; } {
          name = "video-invert";
        };
        video-invert-image = image pkgs video-invert;
        test-pattern = pkgs.callPackage ./nix/rust-package.nix { inherit mxl-sdk ix-native; } {
          name = "test-pattern";
        };
        test-pattern-image = image pkgs test-pattern;
      });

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
        };
      });

      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
