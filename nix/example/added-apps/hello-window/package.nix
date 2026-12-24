{ stdenvNoCC, writeText, src, version }:
stdenvNoCC.mkDerivation {
  pname = "hello-window";
  inherit version;
  dontUnpack = true; # there is no real release: `src` is not used
  installPhase = ''
    mkdir -p $out/bin $out/share/applications
    printf '#!/bin/sh\necho hello\n' > $out/bin/hello
    chmod +x $out/bin/hello
    cp ${writeText "hello.desktop" "[Desktop Entry]\nType=Application\nName=Hello\nExec=hello\n"} $out/share/applications/hello.desktop
  '';
}
