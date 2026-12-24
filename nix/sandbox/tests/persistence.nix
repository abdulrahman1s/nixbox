# `persist`: one entry both keeps a path across reboots and binds it.
{ pkgs, nixpak }:

let
  lib = pkgs.lib;
  helpers = import ../. { inherit pkgs nixpak; };

  sandbox = args: helpers.mkSandboxed ({
    package = pkgs.hello;
    name = "keeper";
    exportDesktopFiles = false;
  } // args);

  keeper = sandbox {
    persist.directories = [ "/.config/keeper" "/Shared" ];
    persist.files = [ "/.keeperrc" ];
    homeBinds.rw = [ "/Shared" "/Scratch" ];
  };
  other = sandbox { name = "other"; persist.directories = [ "/Shared" ]; };
  plain = sandbox { name = "plain"; };

  refused = args: !(builtins.tryEval (sandbox args).drvPath).success;

  expected = {
    directories = [
      { directory = ".config/keeper"; mode = "0700"; }
      { directory = "Shared"; mode = "0700"; }
    ];
    files = [ ".keeperrc" ];
  };
in
# Packages without `persist` are fine, and a path two apps share appears once.
assert helpers.persistenceOf [ keeper other plain pkgs.hello ] == expected;
assert lib.all (path: refused { persist.directories = [ path ]; })
  [ ".config/keeper" "/" "" "/.config/../.ssh" "/.config/" ];
assert refused { persist.files = [ "/../x" ]; };
# Already kept as a whole in /var/lib/sandboxed.
assert refused { separateUser = { }; persist.directories = [ "/.config/keeper" ]; };

pkgs.runCommand "sandbox-persistence-test" { nativeBuildInputs = [ pkgs.jq ]; } ''
  set -euo pipefail
  config_file=$(sed -n '2p' ${keeper.nixpakLauncher})
  args_file=$(jq -r '.bwrap.args' "$config_file")

  # Bound once each: one source and one destination. Only directories are
  # created by the bind itself.
  count() {
    jq --arg path "$1" --arg type "$2" \
      '[.[] | objects | select(.type == $type) | (.dir // .) | select(.b == $path)] | length' "$args_file"
  }
  for path in /.config/keeper /Shared /Scratch; do
    test "$(count "$path" mkdir)" -eq 2 || { echo "$path is not bound once" >&2; exit 1; }
  done
  test "$(count /.keeperrc concat)" -eq 2
  test "$(count /.keeperrc mkdir)" -eq 0

  # The file exists before it is bound, also while it is still a link to a
  # target that was never written.
  launcher=$(readlink -f ${keeper}/bin/keeper)
  mkdir -p home/persist run
  ln -s "$PWD/home/persist/.keeperrc" home/.keeperrc
  # Everything before the sandbox itself is started.
  sed 's|^ *exec /nix/store/.*|exit 0|' "$launcher" > prepare
  grep -qx 'exit 0' prepare
  HOME="$PWD/home" XDG_RUNTIME_DIR="$PWD/run" bash prepare
  test -f home/persist/.keeperrc
  test "$(stat -c %a home/persist/.keeperrc)" = 600
  echo kept > home/persist/.keeperrc
  HOME="$PWD/home" XDG_RUNTIME_DIR="$PWD/run" bash prepare
  test "$(cat home/.keeperrc)" = kept

  touch "$out"
''
