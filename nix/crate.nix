# What nix/package.nix and nix/pin.nix build: the same crate, with and without
# the program itself.
{ lib }:

{
  inherit ((lib.importTOML ../Cargo.toml).package) version;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../src
      ../assets
      # Tests read what the module makes of the example.
      (lib.fileset.fileFilter (file: file.hasExt "rs" || file.hasExt "json") ../tests)
      ./categories.nix
      ./example
    ];
  };

  cargoLock.lockFile = ../Cargo.lock;

  # The TLS library of Cargo.lock: the one of the user's nixpkgs may be too old.
  preBuild = "unset AWS_LC_SYS_USE_SYSTEM";

  meta = {
    description = "An app store for your NixOS configuration, with permissions";
    homepage = "https://github.com/abdulrahman1s/nixbox";
    changelog = "https://github.com/abdulrahman1s/nixbox/blob/main/CHANGELOG.md";
    license = lib.licenses.mit;
    platforms = [ "x86_64-linux" ];
  };
}
