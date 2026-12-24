{ stdenv, pkg-config, wayland, wayland-protocols, wayland-scanner }:

stdenv.mkDerivation {
  name = "sandbox-wayland-context";
  src = ./wayland-context.c;
  dontUnpack = true;
  strictDeps = true;

  nativeBuildInputs = [ pkg-config wayland-scanner ];
  buildInputs = [ wayland ];

  buildPhase = ''
    runHook preBuild
    protocol=${wayland-protocols}/share/wayland-protocols/staging/security-context/security-context-v1.xml
    wayland-scanner client-header "$protocol" security-context-v1-client-protocol.h
    wayland-scanner private-code "$protocol" security-context-v1-protocol.c
    $CC -O2 -Wall -Wextra -I. -o sandbox-wayland-context \
      "$src" security-context-v1-protocol.c \
      $(pkg-config --cflags --libs wayland-client)
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    install -Dm755 sandbox-wayland-context "$out/bin/sandbox-wayland-context"
    runHook postInstall
  '';

  meta.mainProgram = "sandbox-wayland-context";
}
