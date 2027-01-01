# Session launcher: everything a sandbox needs prepared on the host before
# nixpak's own launcher runs.
#
#   1. Session defaults, with a readable error instead of the nixpak
#      launcher's panic when a variable it needs is missing.
#   2. The zone name as TZ (see base.nix on /etc/localtime).
#   3. x11:       the socket of the current X display.
#   4. wayland:   a restricted compositor socket (wayland-context.c).
#   5. bluetooth: a filtering proxy in front of the system bus.
#      audio:     one in front of the sound server (sound.rs), without microphone.
#   6. portals:   the document portal, started (or repaired) before its mount is bound.
#   7. sessionBusArgs: a filtering session-bus proxy, only for an app that runs
#                 as its own user (separate-user.nix); nixpak starts the usual one.
#   8. homeFiles: created when missing; the bind of a missing file is skipped,
#                 and what the app writes there would be lost.
#   9. beforeStart, before everything else.
#  10. handoff:   an app that already runs as its own user takes links without
#                 any of this (separate-user.nix).
#  11. A systemd scope: optional CPU/memory limits, and a control group for every
#      start of the app, by which src/recorder/ knows what it uses.
#
# The helpers report readiness by writing one byte to a pipe this shell
# reads, and exit when that pipe closes — so they never outlive the
# launcher, however it dies. A launcher with helpers stays around to remove
# their sockets; one without simply execs.
{ pkgs, waylandContext, sandboxSound }:

{ name
, appId
, target # nixpak's launcher script
, wayland ? false
, x11 ? false
, sound ? false
, portals ? false
, systemBusTalk ? [ ]
, sessionBusArgs ? null
, scratchBase ? null # where another user can reach the sockets; null: the runtime directory
, resourceLimits ? null
, recordAs ? null # the app's id, when its use is recorded
, beforeStart ? null # as in mkSandboxed
, handoff ? null # a command that succeeds when the running app took the arguments
, homeFiles ? [ ] # $HOME-relative files that must exist before they are bound
}:

let
  lib = pkgs.lib;

  systemBus = systemBusTalk != [ ];
  sessionBus = sessionBusArgs != null;
  supervised = wayland || sound || systemBus || sessionBus;

  scoped = resourceLimits != null || recordAs != null;
  scope = lib.concatStringsSep " " ([
    "${pkgs.systemd}/bin/systemd-run --user --scope --quiet --collect --same-dir"
    (if recordAs != null then ''--slice=app.slice --unit="app-nixbox-${recordAs}-$$" -p IOAccounting=yes'' else ''--unit="${name}-sandbox-$$"'')
    ''--description="${name}${lib.optionalString (resourceLimits != null) " (Restricted)"}"''
  ] ++ lib.optionals (resourceLimits != null) [ "-p CPUQuota=${resourceLimits.cpu}" "-p MemoryMax=${resourceLimits.mem}" ]);
  command = if scoped then ''"''${scope[@]}" ${target}'' else "${target}";

  # The app must not inherit the readiness pipes: holding one open would
  # keep a helper alive after the launcher is gone.
  closeHelperPipes = lib.concatStringsSep " " (
    lib.optional wayland "{wayland_ready}<&-" ++ lib.optional sound "{sound_ready}<&-" ++ lib.optional systemBus "{bus_ready}<&-"
    ++ lib.optional sessionBus "{session_bus_ready}<&-"
  );
in
pkgs.writeShellScript "${name}-sandbox-launcher" ''
  set -euo pipefail

  die() {
    echo "${name}: $*" >&2
    exit 1
  }
  ${lib.optionalString (beforeStart != null) ''

  ${beforeStart} || true
  ''}
  ${lib.optionalString (handoff != null) ''

  # Whatever is refused here is refused again below, with the reason.
  if ${handoff} "$@"; then exit 0; fi
  ''}
  [ -n "''${HOME:-}" ] || die "HOME is not set"
  export XDG_RUNTIME_DIR="''${XDG_RUNTIME_DIR:-/run/user/$UID}"
  [ -d "$XDG_RUNTIME_DIR" ] || die "no session runtime directory at $XDG_RUNTIME_DIR"
  export DBUS_SESSION_BUS_ADDRESS="''${DBUS_SESSION_BUS_ADDRESS:-unix:path=$XDG_RUNTIME_DIR/bus}"

  # glibc reads an unset TZ from /etc/localtime, but ICU (Chromium,
  # Electron) and Qt want the zone's name, which they take from that
  # symlink's target. Inside the sandbox it is a plain file.
  if [ -z "''${TZ:-}" ]; then
    zone=$(${pkgs.coreutils}/bin/readlink -f /etc/localtime 2>/dev/null || true)
    case "$zone" in
      */zoneinfo/?*) export TZ="''${zone##*/zoneinfo/}" ;;
    esac
  fi
  ${lib.concatMapStrings (file: ''

  # Until its first reboot a persisted file is a link to a missing target in
  # /persist; writing through the link creates that target.
  file="$HOME"${lib.escapeShellArg file}
  if [ ! -e "$file" ]; then
    ${pkgs.coreutils}/bin/mkdir -p "$(${pkgs.coreutils}/bin/dirname "$file")"
    ( umask 077; : >> "$file" ) || die "could not create $file"
  fi
  '') homeFiles}
  ${lib.optionalString portals ''

  # The document portal starts on first use, often after the app. bubblewrap
  # skips a missing source, and a mount that appears later never reaches the
  # sandbox: files saved through a portal dialog would then land on its tmpfs
  # and be lost on exit, and files pasted from a file manager would be missing.
  # The call starts the service and returns once the filesystem is mounted.
  start_document_portal() {
    ${pkgs.systemd}/bin/busctl --user --quiet --timeout=10 call \
      org.freedesktop.portal.Documents /org/freedesktop/portal/documents \
      org.freedesktop.portal.Documents GetMountPoint >/dev/null \
      || die "could not start the document portal (systemctl --user status xdg-document-portal)"
  }
  document_portal_mounted() { [ -d "$XDG_RUNTIME_DIR/doc/by-app/${appId}" ]; }

  # Sandboxes whose own bind of the portal still answers, as "busy <app>" when
  # the portal holds documents for them, else "idle <app>". A bind left over
  # from an earlier portal process does not answer and has nothing to lose.
  document_portal_users() {
    local mounts root documents listing
    ${pkgs.gnugrep}/bin/grep -Hos " /by-app/[^ ]* $XDG_RUNTIME_DIR/doc " /proc/[0-9]*/mountinfo \
      | while read -r mounts root _; do
          documents="''${mounts%/mountinfo:}/root$XDG_RUNTIME_DIR/doc"
          [ -d "$documents" ] || continue
          if listing=$(${pkgs.coreutils}/bin/ls -A "$documents" 2>/dev/null) && [ -z "$listing" ]; then
            echo "idle ''${root#/by-app/}"
          else
            echo "busy ''${root#/by-app/}"
          fi
        done | ${pkgs.coreutils}/bin/sort -u || true
  }

  # A second portal, started on a private session bus with this runtime
  # directory, takes the mount away. The real one keeps running and answering
  # without it for as long as a sandbox still holds a bind; only a restart mounts
  # it again. That ends those binds: file dialogs in these apps fail until they
  # are reopened. Acceptable for an app without documents there, but one that has
  # them could no longer save, so then leave the decision to the user.
  # The lock keeps two launches from restarting it under each other.
  repair_document_portal() {
    local users busy idle
    ${pkgs.util-linux}/bin/flock -w 30 9 || die "timed out waiting for another app to repair the document portal"
    if document_portal_mounted; then return; fi
    users=$(document_portal_users)
    busy=$(${pkgs.gnused}/bin/sed -n 's/^busy //p' <<<"$users")
    idle=$(${pkgs.gnused}/bin/sed -n 's/^idle //p' <<<"$users")
    [ -z "$busy" ] || die "the document portal lost its mount at $XDG_RUNTIME_DIR/doc, and restarting it would cut off apps with documents open through it:" $busy \
      "- save and close them and try again, or run: systemctl --user restart xdg-document-portal"
    echo "${name}: the document portal lost its mount, restarting it" >&2
    [ -z "$idle" ] || echo "${name}: reopen these apps before using their file dialogs:" $idle >&2
    ${pkgs.systemd}/bin/systemctl --user restart xdg-document-portal.service \
      || die "could not restart the document portal (systemctl --user status xdg-document-portal)"
    start_document_portal
    document_portal_mounted || die "the document portal is not mounted at $XDG_RUNTIME_DIR/doc"
  }

  start_document_portal
  document_portal_mounted \
    || ( repair_document_portal ) 9>"$XDG_RUNTIME_DIR/sandbox-document-portal.lock" || exit 1
  ''}
  ${lib.optionalString x11 ''

  display=''${DISPLAY:-}
  case "$display" in
    :*)
      display=''${display#:}
      display=''${display%%.*}
      ;;
    *) die "needs a local X display, but DISPLAY is '$display'" ;;
  esac
  case "$display" in
    "" | *[!0-9]*) die "cannot read the display number from DISPLAY='$DISPLAY'" ;;
  esac
  export SANDBOX_X11_SOCKET="/tmp/.X11-unix/X$display"
  [ -S "$SANDBOX_X11_SOCKET" ] || die "no X server socket at $SANDBOX_X11_SOCKET"
  ''}
  ${lib.optionalString scoped ''
  scope=(${scope})
  ${lib.optionalString (resourceLimits == null) ''
  # Nobody to ask on the hidden screen of a trial. Not being recorded is no
  # reason for an app not to start.
  [ -S "$XDG_RUNTIME_DIR/systemd/private" ] || scope=()
  ''}
  ''}
  ${if !supervised then ''
  exec ${command} "$@"
  '' else ''
  # Unix socket paths must fit in 107 bytes; the runtime directory is short.
  scratch=$(${pkgs.coreutils}/bin/mktemp -d "${if scratchBase == null then "$XDG_RUNTIME_DIR" else scratchBase}/sandbox-${name}.XXXXXXXX")
  trap '${pkgs.coreutils}/bin/rm -rf -- "$scratch"' EXIT
  ${lib.optionalString (scratchBase != null) ''
  # The group, inherited from the base directory, is the app's user. Only it
  # can pass the directory, so the sockets themselves may be open.
  ${pkgs.coreutils}/bin/chmod 0750 "$scratch"
  umask 0000
  export SANDBOX_SCRATCH="$scratch"
  ''}

  wait_ready() {
    local byte
    IFS= read -r -N 1 -t 10 -u "$1" byte || die "$2"
  }
  ${lib.optionalString wayland ''

  exec {wayland_ready}< <(
    exec ${waylandContext}/bin/sandbox-wayland-context \
      "$scratch/wayland" ${appId} "''${scratch##*.}" 3 3>&1 >&2
  )
  wait_ready "$wayland_ready" "could not create a restricted Wayland socket (is a compositor running?)"
  ${if scratchBase == null then ''
  # A link when the compositor has nothing to restrict.
  export SANDBOX_WAYLAND_SOCKET=$(${pkgs.coreutils}/bin/readlink -f "$scratch/wayland")
  '' else ''
  [ ! -L "$scratch/wayland" ] || die "this desktop has no Wayland socket for an app that runs as its own user"
  export SANDBOX_WAYLAND_SOCKET="$scratch/wayland"
  ''}
  ''}
  ${lib.optionalString sound ''

  exec {sound_ready}< <(
    exec ${sandboxSound}/bin/sandbox-sound \
      "$scratch/sound" "$XDG_RUNTIME_DIR/pulse/native" 3 3>&1 >&2
  )
  wait_ready "$sound_ready" "the sound filter did not become ready"
  export SANDBOX_SOUND_SOCKET="$scratch/sound"
  ''}
  ${lib.optionalString systemBus ''

  exec {bus_ready}< <(
    exec ${pkgs.xdg-dbus-proxy}/bin/xdg-dbus-proxy \
      unix:path=/run/dbus/system_bus_socket "$scratch/system-bus" \
      --filter ${lib.concatMapStringsSep " " (busName: "--talk=${busName}") systemBusTalk} \
      --fd=3 3>&1 >&2
  )
  wait_ready "$bus_ready" "system D-Bus proxy did not become ready"
  export SANDBOX_SYSTEM_BUS_SOCKET="$scratch/system-bus"
  ''}
  ${lib.optionalString sessionBus ''

  exec {session_bus_ready}< <(
    exec ${pkgs.xdg-dbus-proxy}/bin/xdg-dbus-proxy \
      "$DBUS_SESSION_BUS_ADDRESS" "$scratch/session-bus" \
      --filter ${lib.escapeShellArgs sessionBusArgs} --fd=3 3>&1 >&2
  )
  wait_ready "$session_bus_ready" "session D-Bus proxy did not become ready"
  ''}

  # A background job of a non-interactive shell would read /dev/null.
  ${command} "$@" <&0 ${closeHelperPipes} &
  app=$!
  trap 'kill -TERM "$app" 2>/dev/null || true' TERM HUP
  trap 'kill -INT "$app" 2>/dev/null || true' INT

  # wait returns early when a trapped signal arrives; keep waiting until the
  # application itself is gone.
  status=0
  while :; do
    if wait "$app"; then status=0; else status=$?; fi
    kill -0 "$app" 2>/dev/null || break
  done
  exit "$status"
  ''}
''
