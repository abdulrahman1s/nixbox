# Runs a sandboxed app as its own system user, so other programs of the
# desktop user cannot read the app's data or memory.
#
#   session side (desktop user)      system side (root, then the app's user)
#   launcher.nix                     sandboxed-<name>@.service, one per launch
#     restricted Wayland socket        mounts: private home, shared folders
#     filtered session/system bus      validates the request
#     client.py  ── launch.sock ──>    nixpak launcher -> bubblewrap -> app
#
#   - Every app has a system user `sandboxed-<name>`, its data in
#     /var/lib/sandboxed/<name> (mode 0700; the parent is persisted as a whole)
#     and its sockets in /run/sandboxed/<name>. Apps cannot reach each other's.
#   - Shared folders and session sockets are ID-mapped mounts: a file the
#     desktop user owns appears to be the app's own, and the reverse. No ACLs.
#     They are noexec: a config file or library planted in one by another
#     program must not become code inside the app.
#   - Inside bubblewrap the app has the desktop user's uid. Peers on the
#     session bus compare that uid with the proxy's, which really has it.
#   - The bus proxies run in the session, so services see an ordinary,
#     unsandboxed client. Portals then answer with real paths. The document
#     portal's own mount is unreachable: FUSE admits only the user who
#     mounted it.
#   - Requests may name links and files in shared folders, and the options in
#     `allowedArgs`. Anything else could turn the app against its own data
#     (--remote-debugging-port, --load-extension).
#
#   - `adopt` takes over data the app kept in the desktop user's home before.
#     `move`: copied on the first launch, and the original handed to root, so
#     it stays as a backup nobody else can read; `lock`: only handed to root;
#     `copy`: only copied. Undo with
#     `sudo chown -h <hostUser>:users <the original>`. `running` is a regular
#     expression for the command line of the old app, which must be closed.
#     `state` is an earlier data directory of the same app, under another
#     system user; it is copied and left in place.
#
#   - `handoff` is for apps made of Chromium, where a second start only passes its
#     arguments to the first and ends. A small service (src/handoff/) passes them
#     on at once instead of building a sandbox for that. It runs as the app's
#     user, takes links and `allowedArgs` but no files, and reaches nothing but
#     sockets. Whatever it does not take is started the usual way.
#     `profile`: the profile; `inside`: the TMPDIR of the app, as the app sees it;
#     `outside`: the folder that is bound there. $HOME-relative, except `inside`.
#
# Not protected against: a program of the desktop user that watches the
# screen or sends input to the app's window.
{ pkgs }:

{ name
, appId
, hostUser
, homeBinds # as in mkSandboxed; `shared` ones come from the desktop user
, configDir
, shared ? { } # { rw, ro }: $HOME-relative folders of the desktop user
, runtimeSockets ? [ ] # extra sockets in the desktop user's runtime directory
, extraGroups ? [ ]
, adopt ? null # { move; copy; lock; running; state; }
, allowedArgs ? [ ] # regular expressions, matched against a whole argument
, handoff ? null # { profile; inside; outside; }
, nixpakLauncher
}:

let
  lib = pkgs.lib;
  home = "/home/${hostUser}";
  user = "sandboxed-${name}";
  state = "/var/lib/sandboxed/${name}";
  runDir = "/run/sandboxed/${name}";
  sharedRw = shared.rw or [ ];
  sharedRo = shared.ro or [ ];

  # What the app keeps for itself.
  private = lib.subtractLists (sharedRw ++ sharedRo) (
    lib.optional (configDir != null) "/.config/${configDir}" ++ homeBinds.rw ++ homeBinds.ro
  );

  moved = adopt.move or [ ];
  copied = moved ++ adopt.copy or [ ];
  locked = moved ++ adopt.lock or [ ];
  oldState = adopt.state or null;

  python = "${pkgs.python3}/bin/python3";
  settings = pkgs.writeText "${user}-settings.json" (builtins.toJSON {
    inherit name home runDir allowedArgs nixpakLauncher;
    shared = sharedRw ++ sharedRo;
  });

  handoffProgram = lib.getExe (pkgs.callPackage ../handoff.nix { });
  handoffSocket = "${runDir}/handoff.sock";
  handoffSettings = pkgs.writeText "${user}-handoff.json" (builtins.toJSON {
    inherit allowedArgs;
    singleton = {
      inherit (handoff) inside;
      profile = state + handoff.profile;
      outside = state + handoff.outside;
    };
  });

  # Data already there, such as a trial profile, is kept beside the new copy.
  adoptOne = pkgs.writeShellScript "${user}-adopt" ''
    set -euo pipefail
    umask 077
    from=$1 to=$2
    mkdir -p "$(dirname "$to")"
    rm -rf "$to.incoming"
    cp -r --reflink=auto --preserve=timestamps "$from" "$to.incoming"
    rm -f "$to.incoming"/Singleton*
    if [ -e "$to" ]; then mv -T "$to" "$to.before-$(date +%Y%m%d-%H%M%S)"; fi
    mv -T "$to.incoming" "$to"
  '';

  # Root, in the unit's own mount namespace. Takes no input from the caller.
  start = pkgs.writeShellScript "${user}-start" ''
    set -euo pipefail
    PATH=${lib.makeBinPath [ pkgs.coreutils pkgs.util-linux pkgs.procps ]}
    uid=$(id -u ${user}) gid=$(id -g ${user})
    host_uid=$(id -u ${hostUser}) host_gid=$(id -g ${hostUser})
    runtime=/run/user/$host_uid
    idmap="X-mount.idmap=u:$host_uid:$uid:1 g:$host_gid:$gid:1"
    stage=${runDir}/stage

    install -d -m 0700 -o "$uid" -g "$gid" ${state}
    mount --make-rprivate /
    mkdir -p "$stage"
    mount -t tmpfs -o "mode=0755" tmpfs "$stage"
    own() { install -d -m 0700 -o "$uid" -g "$gid" "$@"; }
    own "$stage/home" "$stage/runtime" "$stage/runtime/pulse" "$stage/adopt"

    parents() {
      local at=$1 part
      local -a parts
      IFS=/ read -ra parts <<<"''${2#/}"
      for part in "''${parts[@]::''${#parts[@]}-1}"; do
        at=$at/$part
        [ -d "$at" ] || own "$at"
      done
    }

    # share SOURCE BASE SUFFIX OPTIONS
    share() {
      local target=$2$3
      # A link could lead anywhere the desktop user cannot go.
      if [ -L "$1" ] || [ ! -e "$1" ]; then return 0; fi
      parents "$2" "$3"
      if [ -d "$1" ]; then own "$target"; else touch "$target"; fi
      mount --bind -o "$idmap,nosuid,nodev,noexec$4" "$1" "$target"
    }

    ${lib.concatMapStringsSep "\n    " (path: ''share "${home}${path}" "$stage/home" "${path}" ""'') sharedRw}
    ${lib.concatMapStringsSep "\n    " (path: ''share "${home}${path}" "$stage/home" "${path}" ,ro'') sharedRo}
    for socket in ${lib.escapeShellArgs ([ "/pulse/native" "/pipewire-0" ] ++ runtimeSockets)}; do
      share "$runtime$socket" "$stage/runtime" "$socket" ""
    done

    ${lib.optionalString (adopt != null) ''
      # One launch at a time; the marker comes last, so a failed or interrupted
      # copy starts over and leaves the original as it was.
      exec {adopting}>${runDir}/adopt.lock
      flock "$adopting"
      if [ ! -e ${state}/.adopted ]; then
        refuse() {
          # Closing with the request unread would reset the connection.
          IFS= read -r -t 5 _ || true
          printf '{"error": "%s"}' "$1" >&0
          echo "${name}: $1" >&2
          exit 0
        }
        close_first="close the old ${name} first; its data moves on the next start"
        ${lib.optionalString (adopt ? running) ''
          if pgrep -u "$host_uid" -f -- ${lib.escapeShellArg adopt.running} >/dev/null; then
            refuse "$close_first"
          fi
        ''}
        ${lib.optionalString (oldState != null) ''
          if [ -d ${oldState} ]; then
            if pgrep -u "$(stat -c %u ${oldState})" >/dev/null; then refuse "$close_first"; fi
            # Beside the target first: an interrupted copy is not used.
            rm -rf ${state}.incoming
            cp -a --reflink=auto ${oldState} ${state}.incoming \
              && chown -hR "$uid:$gid" ${state}.incoming \
              || refuse "could not copy the old data (see the system journal); nothing was changed"
            if [ -n "$(ls -A ${state})" ]; then
              mv -T ${state} "${state}.before-$(date +%Y%m%d-%H%M%S)"
            else
              rmdir ${state}
            fi
            mv -T ${state}.incoming ${state}
          fi
        ''}
        as_app() { setpriv --reuid "$uid" --regid "$gid" --clear-groups --no-new-privs "$@"; }
        for path in ${lib.escapeShellArgs copied}; do
          # Already root's: copied by a launch that ended before the marker.
          [ "$(stat -c %u "${home}$path" 2>/dev/null)" = "$host_uid" ] || continue
          share "${home}$path" "$stage/adopt" "$path" ,ro
          [ -d "$stage/adopt$path" ] || continue
          # Read and written with the app's rights, through the ID mapping.
          as_app ${adoptOne} "$stage/adopt$path" "${state}$path" \
            || refuse "could not copy the old data (see the system journal); nothing was changed"
        done
        for path in ${lib.escapeShellArgs locked}; do
          if [ -d "${home}$path" ] && [ ! -L "${home}$path" ]; then
            chown -h root:root "${home}$path"
            chmod -h 0700 "${home}$path"
          fi
        done
        touch ${state}/.adopted
      fi
      exec {adopting}>&-
    ''}
    # Links, so the app's data is only ever reached with the app's rights.
    for path in ${lib.escapeShellArgs private}; do
      parents "$stage/home" "$path"
      ln -s "${state}$path" "$stage/home$path"
    done

    mkdir -p "$runtime"
    mount --rbind "$stage/home" ${home}
    mount --rbind "$stage/runtime" "$runtime"

    exec setpriv --reuid "$uid" --regid "$gid" --init-groups \
      --inh-caps=-all --bounding-set=-all --no-new-privs \
      env HOME=${home} USER=${hostUser} LOGNAME=${hostUser} \
        XDG_RUNTIME_DIR="$runtime" SANDBOX_HOST_UID="$host_uid" SANDBOX_HOST_GID="$host_gid" \
        ${python} -I ${./separate-user-server.py} ${settings} ${lib.escapeShellArgs private}
  '';
in
{
  inherit runDir;
  handoff = if handoff == null then null else "${handoffProgram} ask ${handoffSocket}";

  # The app sees the desktop user's IDs.
  bubblewrap = pkgs.writeShellScriptBin "bwrap" ''
    exec ${pkgs.bubblewrap}/bin/bwrap --unshare-user \
      --uid "$SANDBOX_HOST_UID" --gid "$SANDBOX_HOST_GID" "$@"
  '';

  client = pkgs.writeShellScript "${name}-client" ''
    export PATH=${lib.makeBinPath [ pkgs.libnotify ]}:$PATH
    exec ${python} -I ${./separate-user-client.py} ${settings} "$@"
  '';

  module = {
    users.groups.${user} = { };
    users.users.${user} = {
      isSystemUser = true;
      group = user;
      home = state;
      # GPU display nodes and ALSA. Not `input`: that is every keyboard.
      extraGroups = [ "video" "render" "audio" ] ++ extraGroups;
    };

    systemd.tmpfiles.settings."10-sandboxed" =
      let
        root = { mode = "0755"; user = "root"; group = "root"; };
      in
      {
        "/var/lib/sandboxed".d = root;
        "/run/sandboxed".d = root;
        ${runDir}.d = root;
        # Session sockets: made by the desktop user, reached by the app's group.
        "${runDir}/session".d = { mode = "2750"; user = hostUser; group = user; };
      };

    systemd.sockets."nixbox-handoff-${name}" = lib.mkIf (handoff != null) {
      description = "Hand links to the running ${name}";
      wantedBy = [ "sockets.target" ];
      after = [ "systemd-tmpfiles-setup.service" ];
      listenStreams = [ handoffSocket ];
      socketConfig = {
        SocketUser = hostUser;
        SocketMode = "0600";
      };
    };

    # It stays, so that only the first link waits for its start.
    systemd.services."nixbox-handoff-${name}" = lib.mkIf (handoff != null) {
      description = "Hand links to the running ${name}";
      serviceConfig = {
        ExecStart = "${handoffProgram} serve ${handoffSettings}";
        StandardInput = "socket";
        StandardOutput = "journal";
        StandardError = "journal";
        User = user;
        Group = user;
        UMask = "0077";
        MemoryMax = "64M";
        TasksMax = 32;
        # It connects to the app's socket, and does nothing else.
        CapabilityBoundingSet = "";
        DevicePolicy = "closed";
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        NoNewPrivileges = true;
        PrivateDevices = true;
        PrivateNetwork = true;
        PrivateTmp = true;
        ProcSubset = "pid";
        ProtectClock = true;
        ProtectControlGroups = true;
        ProtectHome = true;
        ProtectHostname = true;
        ProtectKernelLogs = true;
        ProtectKernelModules = true;
        ProtectKernelTunables = true;
        ProtectProc = "invisible";
        ProtectSystem = "strict";
        RestrictAddressFamilies = [ "AF_UNIX" ];
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        SystemCallArchitectures = "native";
        SystemCallFilter = [ "@system-service" "~@privileged @resources" ];
      };
    };

    systemd.sockets.${user} = {
      description = "Start ${name} as its own user";
      wantedBy = [ "sockets.target" ];
      after = [ "systemd-tmpfiles-setup.service" ];
      listenStreams = [ "${runDir}/launch.sock" ];
      socketConfig = {
        Accept = true;
        SocketUser = hostUser;
        SocketMode = "0600";
        MaxConnections = 32;
      };
    };

    systemd.services."${user}@" = {
      description = "${name} as its own user";
      # A rebuild must not close the running app.
      restartIfChanged = false;
      stopIfChanged = false;
      unitConfig.CollectMode = "inactive-or-failed";
      serviceConfig = {
        ExecStart = start;
        PrivateMounts = true;
        StandardInput = "socket";
        StandardOutput = "journal";
        StandardError = "journal";
        # The default slices have a backslash in their names, which nftables
        # rules cannot match.
        Slice = "sandboxed.slice";
        KillMode = "mixed";
        TimeoutStopSec = 10;
        # Read by src/recorder/.
        IPAccounting = true;
        IOAccounting = true;
      };
    };
  };
}
