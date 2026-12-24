# Desktop entry export: every way a desktop can start a sandboxed app must go
# through its launcher.
{ pkgs, nixpak }:

let
  helpers = import ../. { inherit pkgs nixpak; };

  # Shaped like a browser's entry: an absolute Exec, actions that repeat it,
  # keys that start or probe the program by other means, and a hidden twin.
  entry = exec: ''
    [Desktop Entry]
    Type=Application
    Name=Demo
    Name[de]=Demo auf Deutsch
    Exec=${exec} --flag %U
    TryExec=demo
    DBusActivatable=true
    Icon=demo
    StartupWMClass=demo-class
    MimeType=text/plain;
    Actions=new-window;private;

    [Desktop Action new-window]
    Name=New Window
    Exec=${exec}

    [Desktop Action private]
    Name=Private Window
    StartupWMClass=demo-class
    Exec=${exec} --private
  '';

  package = pkgs.runCommand "demo" { } ''
    mkdir -p "$out/bin" "$out/share/applications"
    printf '#!/bin/sh\n' > "$out/bin/demo"
    chmod +x "$out/bin/demo"
    cat > "$out/share/applications/demo.desktop" <<EOF
    ${entry "$out/bin/demo"}
    EOF
    # The main group only, hidden.
    sed '/^$/,$d' "$out/share/applications/demo.desktop" \
      > "$out/share/applications/org.example.Demo.desktop"
    echo NoDisplay=true >> "$out/share/applications/org.example.Demo.desktop"
  '';

  sandbox = helpers.mkSandboxed {
    inherit package;
    name = "demo";
    configDir = null;
  };

  renamed = helpers.mkSandboxed {
    inherit package;
    name = "demo-renamed";
    executableName = "demo";
    configDir = null;
    displayName = "Demo (Secure)";
    wmClass = "other-class";
  };

  foreignAction = pkgs.writeText "foreign.desktop" ''
    [Desktop Entry]
    Type=Application
    Name=Demo
    Exec=demo %U
    Actions=helper;

    [Desktop Action helper]
    Name=Helper
    Exec=demo-helper
  '';
in
pkgs.runCommand "sandbox-desktop-entry-test" { nativeBuildInputs = [ pkgs.python3 ]; } ''
  set -euo pipefail

  # `! grep` would not stop the build: errexit ignores inverted commands.
  absent() {
    if grep -q -- "$1" "$2"; then
      echo "unexpected '$1' in $2" >&2
      exit 1
    fi
  }

  exported=${sandbox}/share/applications/com.sandboxed.demo.desktop
  launcher=${sandbox}/bin/demo
  test "$(ls ${sandbox}/share/applications)" = com.sandboxed.demo.desktop

  # Every Exec goes through the launcher and keeps its own arguments.
  test "$(grep -c '^Exec=' "$exported")" -eq 3
  test "$(grep -c "^Exec=$launcher" "$exported")" -eq 3
  grep -qxF "Exec=$launcher --flag %U" "$exported"
  grep -qxF "Exec=$launcher --private" "$exported"
  absent ${package}/bin/demo "$exported"

  # Nothing else may start or probe the program.
  absent '^TryExec=' "$exported"
  absent '^DBusActivatable=' "$exported"

  # Upstream identity is kept unless the caller overrides it.
  grep -qxF 'Name=Demo' "$exported"
  grep -qxF 'StartupWMClass=demo-class' "$exported"
  test "$(grep -c '^StartupWMClass=' "$exported")" -eq 1
  grep -qxF 'StartupNotify=true' "$exported"

  overridden=${renamed}/share/applications/com.sandboxed.demo-renamed.desktop
  grep -qxF 'Name=Demo (Secure)' "$overridden"
  grep -qxF 'Name[de]=Demo auf Deutsch' "$overridden"
  grep -qxF 'StartupWMClass=other-class' "$overridden"

  # An action that runs another program cannot be sandboxed by rewriting it.
  if python3 ${../desktop-entry.py} ${foreignAction} rejected.desktop --exec "$launcher" 2> error; then
    echo "an action running a different program was accepted" >&2
    exit 1
  fi
  grep -q 'demo-helper' error

  touch "$out"
''
