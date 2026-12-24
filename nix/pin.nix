# Only the pin refresher, for CI: no GTK, and no library of the system.
{ lib, callPackage, makeBinaryWrapper, git, nix }:

let crate = import ./crate.nix { inherit lib; };
in
callPackage ./libraries.nix { } (crate // {
  pname = "nixbox-pin";

  nativeBuildInputs = [ makeBinaryWrapper ];
  buildNoDefaultFeatures = true;
  cargoBuildFlags = [ "--bin=nixbox-pin" ];

  postFixup = "wrapProgram $out/bin/nixbox-pin --prefix PATH : ${lib.makeBinPath [ git nix ]}";

  meta = crate.meta // {
    description = "Pins the newest releases of apps, for a nightly job";
    mainProgram = "nixbox-pin";
  };
})
