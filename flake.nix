{
  description = "Update the apps and the system of a NixOS flake, from a window or a terminal";

  inputs.nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
    in
    {
      nixosModules.default = ./nix/module.nix;

      packages.${system} = {
        default = pkgs.callPackage ./nix/package.nix { };
        pin = pkgs.callPackage ./nix/pin.nix { };
      };

      checks.${system} = {
        # Building the package runs the unit tests.
        package = self.packages.${system}.default;
        module = import ./nix/check.nix { inherit self nixpkgs pkgs; };
      };
    };
}
