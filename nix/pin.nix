# Only the pin refresher, for CI: no GTK, and no library of the system.
{ lib, rustPlatform, makeBinaryWrapper, git, nix }:

let crate = import ./crate.nix { inherit lib; };
in
rustPlatform.buildRustPackage (crate // {
  pname = "nixbox-pin";

  nativeBuildInputs = [ makeBinaryWrapper ];
  buildNoDefaultFeatures = true;
  checkNoDefaultFeatures = true;
  cargoBuildFlags = [ "--bin=nixbox-pin" ];
  nativeCheckInputs = [ git ];

  postFixup = "wrapProgram $out/bin/nixbox-pin --prefix PATH : ${lib.makeBinPath [ git nix ]}";

  meta = crate.meta // {
    description = "Pins the newest releases of apps, for a nightly job";
    mainProgram = "nixbox-pin";
  };
})
