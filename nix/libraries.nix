# buildRustPackage in two steps: the libraries of Cargo.lock are compiled on their
# own, so a change of the program does not compile them again.
{ lib, rustPlatform, runCommandLocal, zstd }: package:

let
  manifest = lib.importTOML ../Cargo.toml;
  # Every release changes the version, which the libraries do not need.
  unversioned = file: builtins.replaceStrings
    [ "name = \"nixbox\"\nversion = \"${manifest.package.version}\"" ]
    [ "name = \"nixbox\"\nversion = \"0.0.0\"" ]
    (builtins.readFile file);
  lock = unversioned ../Cargo.lock;

  libraries = rustPlatform.buildRustPackage (removeAttrs package [ "postInstall" "postFixup" "desktopItems" ] // {
    pname = "${package.pname}-libraries";
    version = "0";
    # An empty program that uses the same ones, in a folder of the same name.
    src = runCommandLocal "source" {
      manifest = unversioned ../Cargo.toml;
      inherit lock;
      passAsFile = [ "manifest" "lock" ];
    } ''
      mkdir -p $out/src
      cp $manifestPath $out/Cargo.toml
      cp $lockPath $out/Cargo.lock
      touch $out/src/lib.rs
      for program in ${lib.escapeShellArgs (map (bin: bin.path) manifest.bin)}; do
        install -D <(echo 'fn main() {}') $out/$program
      done
    '';
    cargoLock.lockFileContents = lock;
    installPhase = ''
      find target -name '*nixbox*' -prune -exec rm -r {} +
      tar -cf - target | ${lib.getExe zstd} -T0 -3 -o $out
    '';
    dontFixup = true;
    doCheck = false;
  });
in
rustPlatform.buildRustPackage (package // {
  # They compile everything once more; `make test` runs them.
  doCheck = false;
  # Cargo compiles again what is older than its source, which was copied just now.
  preBuild = package.preBuild or "" + ''

    ${lib.getExe zstd} -dc ${libraries} | tar -xf -
    touch unpacked
    find target -exec touch -hr unpacked {} +
    rm unpacked
  '';
  passthru = package.passthru or { } // { inherit libraries; };
})
