# Only the program that hands links to an app that already runs as its own user
# (nix/sandbox/separate-user.nix): no GTK, and no library of the system.
{ lib, callPackage }:

let crate = import ./crate.nix { inherit lib; };
in
callPackage ./libraries.nix { } (crate // {
  pname = "nixbox-handoff";

  buildNoDefaultFeatures = true;
  cargoBuildFlags = [ "--bin=nixbox-handoff" ];

  meta = crate.meta // {
    description = "Hands links to an app that already runs as its own user";
    mainProgram = "nixbox-handoff";
  };
})
