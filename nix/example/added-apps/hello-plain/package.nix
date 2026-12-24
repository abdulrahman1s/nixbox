{ stdenvNoCC, writeText, src, version, extraFiles }:
stdenvNoCC.mkDerivation {
  pname = "hello-plain";
  inherit version;
  dontUnpack = true; # there is no real release: `src` is not used
  passthru = { inherit (extraFiles) picture; };
  installPhase = ''
    mkdir -p $out/bin $out/share/applications
    printf '#!/bin/sh\necho plain\n' > $out/bin/hello
    chmod +x $out/bin/hello
    cp ${writeText "hello.desktop" "[Desktop Entry]\nType=Application\nName=Hello\nExec=hello\n"} $out/share/applications/hello-plain.desktop
  '';
}
