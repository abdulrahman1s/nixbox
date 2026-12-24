# The programs that look into an app and try it, on real ones.
{ pkgs, nixbox }:

let
  try = "${nixbox}/libexec/nixbox-try";
  # With a program to run, as a build has no login shell.
  window = pkgs.writeShellScript "window" "exec ${pkgs.foot}/bin/foot ${pkgs.coreutils}/bin/sleep 60";
  broken = pkgs.writeShellScript "broken" "echo no such display >&2; exit 3";
  # A build has no /etc/dbus-1.
  session = pkgs.writeShellScriptBin "dbus-run-session"
    "exec ${pkgs.dbus}/bin/dbus-run-session --dbus-daemon=${pkgs.dbus}/bin/dbus-daemon --config-file=${pkgs.dbus}/share/dbus-1/session.conf \"$@\"";
in
pkgs.runCommand "nixbox-tools-check"
{
  nativeBuildInputs = with pkgs; [ dpkg unzip zip zstd xz squashfsTools binutils file jq sway session ];
}
''
  set -euo pipefail
  inspect() { rm -rf unpacked*; ${nixbox}/libexec/nixbox-inspect "$1" > report; cat report; }
  contains() { grep -qF -- "$1" report || { echo "missing: $1"; exit 1; }; }

  mkdir -p release/DEBIAN release/usr/bin
  cp ${pkgs.hello}/bin/hello release/usr/bin/
  printf 'Package: hello\nVersion: 1\nArchitecture: amd64\nMaintainer: nobody <nobody@example.org>\nDescription: hello\n' > release/DEBIAN/control
  dpkg-deb --root-owner-group --build release hello.deb
  (cd release && zip -qr ../hello.zip usr)
  tar -cJf hello.tar.xz -C release usr
  for file in "hello.deb:Debian package" "hello.zip:zip archive" "hello.tar.xz:tar archive"; do
    inspect "''${file%%:*}"
    contains "kind: ''${file#*:}"
    contains "[usr/bin/hello]"
    contains "needs: libc.so.6"
  done

  # An AppImage: a runtime with its mark, and a file system behind it.
  mksquashfs release/usr files.squashfs -quiet -no-progress
  cp ${pkgs.hello}/bin/hello hello.AppImage
  chmod +w hello.AppImage
  printf 'AI\x02' | dd of=hello.AppImage bs=1 seek=8 conv=notrunc status=none
  read -r start size count < <(readelf -hW hello.AppImage | awk -F: '/Start of section|Size of section|Number of section/ { print $2 + 0 }' | xargs)
  truncate -s $((start + size * count)) hello.AppImage
  cat files.squashfs >> hello.AppImage
  inspect hello.AppImage
  contains "kind: AppImage"
  contains "[squashfs-root/bin/hello]"

  export XDG_RUNTIME_DIR=$PWD/run TRY_DATA_DIRS=${pkgs.xdg-desktop-portal}/share
  mkdir -m 700 run
  ${try} ${window} | tee answer
  jq -e '.tried and .window and .exit == null' answer
  ${try} ${broken} | tee answer
  jq -e '.tried and (.window | not) and .exit == 3 and (.log | contains("no such display"))' answer
  test -z "$(ls run)"
  touch $out
''
