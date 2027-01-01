{
  description = "An app store for your NixOS configuration, with permissions";

  inputs.nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";
  # Only for the sandbox of windowed apps.
  inputs.nixpak = {
    url = "github:nixpak/nixpak";
    inputs.nixpkgs.follows = "nixpkgs";
  };
  # Only for the checks.
  inputs.impermanence = {
    url = "github:nix-community/impermanence";
    inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs = { self, nixpkgs, nixpak, impermanence }:
    let
      inherit (nixpkgs) lib;
      eachSystem = make: lib.genAttrs [ "x86_64-linux" "aarch64-linux" ] (system: make system nixpkgs.legacyPackages.${system});
    in
    {
      nixosModules.default.imports = [ ./nix/module.nix (import ./nix/sandbox.nix { inherit nixpak; }) ];

      packages = eachSystem (system: pkgs: {
        default = pkgs.callPackage ./nix/package.nix { };
        pin = pkgs.callPackage ./nix/pin.nix { };
        handoff = pkgs.callPackage ./nix/handoff.nix { };
      });

      devShells = eachSystem (system: pkgs: {
        default = pkgs.mkShell {
          # What the package is built and tested with.
          inputsFrom = [ self.packages.${system}.default ];
          packages = with pkgs; [ cargo rustc clippy rustfmt rust-analyzer actionlint jq git zsh nvd file unzip zstd ];
          RUST_SRC_PATH = pkgs.rustPlatform.rustLibSrc;
        };
      });

      checks = eachSystem (system: pkgs: {
        # The unit tests are not in it: `make test`.
        package = self.packages.${system}.default;
        inherit (self.packages.${system}) handoff pin;
        tools = import ./nix/check-tools.nix { inherit pkgs; nixbox = self.packages.${system}.default; };
        module = import ./nix/check.nix { inherit self nixpkgs pkgs impermanence; };
      } // lib.mapAttrs' (file: _: {
        name = "sandbox-${lib.removeSuffix ".nix" file}";
        value = import (./nix/sandbox/tests + "/${file}") { inherit pkgs nixpak; };
      }) (builtins.readDir ./nix/sandbox/tests));
    };
}
