{
  description = "Inkgrain, a PDF and SVG paper renderer";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" "x86_64-darwin" "aarch64-darwin" ];
      forSystems = nixpkgs.lib.genAttrs systems;
    in {
      packages = forSystems (system:
        let pkgs = import nixpkgs { inherit system; };
        in {
          default = pkgs.rustPlatform.buildRustPackage {
            pname = "inkgrain";
            version = "0.1.0";
            src = nixpkgs.lib.cleanSource self;
            cargoLock.lockFile = ./Cargo.lock;
            meta.mainProgram = "inkgrain";
          };
        });
      checks = forSystems (system: { inkgrain = self.packages.${system}.default; });
      devShells = forSystems (system:
        let pkgs = import nixpkgs { inherit system; };
        in {
          default = pkgs.mkShell {
            packages = [ pkgs.cargo pkgs.rustc pkgs.rustfmt pkgs.clippy ];
          };
        });
    };
}
