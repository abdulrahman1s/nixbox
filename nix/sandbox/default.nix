# ============================================================================
# NixPak Sandbox Framework
# ============================================================================
#
# `mkSandboxed` wraps a package so that `bin/<name>` starts it inside a
# bubblewrap sandbox built by nixpak. A launch goes through:
#
#   [path-binding.nix]  resolve argv to the host paths to bind (pathBinding)
#   launcher.nix        host side: session checks, restricted Wayland socket,
#                       sound filter, system-bus proxy, document portal, resource limits
#   nixpak's launcher   session-bus proxy, bubblewrap
#   entry shim          inside: drops variables that arrived empty, runs the app
#
# What a sandbox contains is the base (base.nix) plus the presets the app
# lists (presets.nix, with what each really grants) plus its own `homeBinds`,
# `persist` and `extraPerms`.
#
# Arguments:
#   package          - the application.
#   name             - launcher name (`bin/<name>`) and the appId suffix.
#   executableName / binPath - the program inside `package`; binPath defaults
#                      to bin/<executableName>.
#   presets          - permission presets, e.g. [ "network" "wayland" "gpu" ].
#   homeBinds        - { rw = [ "/Downloads" ]; ro = [ "/Videos" ]; }, paths
#                      relative to $HOME. `rw` entries are directories and are
#                      created at launch. Never bind all of $HOME.
#   persist          - { directories = [ "/.config/foo" ]; files = [ "/.foorc" ]; },
#                      what the app keeps across reboots, relative to $HOME.
#                      Also bound read-write, so not repeated in homeBinds.
#                      $HOME is wiped at boot: anything else the app writes,
#                      configDir included, lasts until then. Directories are
#                      created with mode 0700. Prefer them to files: a file is
#                      a mount of its own, so an app that saves by renaming a
#                      new file over it fails, and it starts out empty.
#                      Takes effect with programs.nixbox.impermanence, or through
#                      `persistenceOf`.
#   configDir        - ~/.config/<configDir>, read-write, created at launch.
#                      null for an app that keeps nothing there.
#   extraPackages    - programs put on PATH inside the sandbox. PATH is fixed:
#                      the portal-backed xdg-utils plus these.
#   envPassthrough   - extra host variables to forward when they are set.
#   waitFor          - pgrep arguments, e.g. [ "-x" "Unity" ]: keep the sandbox
#                      open while a process matches. Its PID namespace ends
#                      with its first process, which would otherwise kill
#                      windows the app started detached.
#   disableMangoHud  - turn off the MangoHud layer the session enables globally;
#                      a sandbox cannot read the host's MangoHud blacklist.
#   extraPerms       - a nixpak module for everything else; overrides the base
#                      and the presets.
#   pathBinding      - null | "dir" | "file": bind the paths named on the
#                      command line, per launch. "dir" binds a file's parent
#                      (sidecar files stay reachable), "file" binds only the
#                      file and refuses directories. Up to 16 paths. Not a
#                      preset — it has to wrap the entry binary. Semantics
#                      and refusals: path-binding.nix.
#   separateUser     - { shared; allowedArgs; ... }: run the app as its own
#                      system user, out of reach of the desktop user's other
#                      programs. nix/sandbox.nix adds its `module`. Arguments and
#                      guarantees: separate-user.nix, also for `handoff`, which
#                      opens links in a running Chromium app much faster.
#   beforeStart      - a command the desktop user runs on the host before every
#                      start, also one that the running app takes over. The app
#                      starts even if it fails, but waits for it.
#   resourceLimits   - { cpu = "200%"; mem = "4G"; } through a systemd scope.
#   extraBinNames    - additional names for the launcher.
#   exportDesktopFiles, desktopFile, displayName, icon, wmClass
#                    - desktop entry export (desktop-entry.py). The package's
#                      one visible entry is installed as <appId>.desktop with
#                      every Exec pointed at the launcher; desktopFile picks
#                      one when there are several. displayName, icon (a file)
#                      and wmClass replace the upstream values when given.
#
# Ordering inside the sandbox, fixed by nixpak: rw binds, ro binds, the
# private /tmp, /dev, then `bind.dev`. So a bind under /tmp or /dev, or one
# that must win over a static bind, goes in `bind.dev` — the path-binding
# slots and the X11 socket do.
#
# Accepted exposure (deliberate; do not assume more than this):
#   - The whole /nix/store is readable. Binding only an app's closure would
#     hide the rest of the system, but GPU drivers, fonts and themes reach
#     the sandbox through paths outside any app closure.
#   - No seccomp filter: Flatpak's would stop Chromium's own sandbox and
#     Proton's containers from creating their namespaces.
#   - `network` (pasta) still reaches the host's ports that are bound to
#     all interfaces, through its LAN address; `host-network` is the host's
#     namespace. See presets.nix for those and for what x11, microphone,
#     gpu and secrets include.
# ============================================================================
{ pkgs, nixpak, hostUser ? null }:

let
  lib = pkgs.lib;

  # NixPak's launcher sometimes collects the exit status of the app before the
  # part that waits for it, and panics. To be removed with a NixPak that has the
  # patch, which then no longer applies.
  callPackage = file: args:
    let package = pkgs.callPackage file args; in
    if package.pname or null == "nixpak-launcher" then
      package.overrideAttrs { patches = [ ./nixpak-reaper.patch ]; patchFlags = [ "-p2" ]; }
    else package;

  mkNixPak = nixpak.lib.nixpak {
    inherit lib;
    pkgs = pkgs // { inherit callPackage; };
  };

  sandboxedXdgUtils = pkgs.callPackage ./xdg-utils.nix { };
  waylandContext = pkgs.callPackage ./wayland-context.nix { };
  sandboxSound = pkgs.callPackage ./sound.nix { };

  base = import ./base.nix { inherit pkgs sandboxedXdgUtils; };
  selectPresets = import ./presets.nix { inherit pkgs; };
  mkLauncher = import ./launcher.nix { inherit pkgs waylandContext sandboxSound; };
  mkSeparateUser = import ./separate-user.nix { inherit pkgs; };
  pathBindingLib = import ./path-binding.nix { inherit pkgs; };
  inherit (pathBindingLib) maxPathSlots mkPathBindingLauncher unusedSlotPath;

  # Reads both lists strictly, so a misspelled name is an error, not lost data.
  readPersist = { directories ? [ ], files ? [ ] }: { inherit directories files; };
  persistDirectories = persist: (readPersist persist).directories;
  persistFiles = persist: (readPersist persist).files;
  validPersistPath = path:
    lib.hasPrefix "/" path
    && lib.all (part: !lib.elem part [ "" "." ".." ]) (lib.splitString "/" (lib.removePrefix "/" path));

  # The `persist` of all given packages, as a value for
  # environment.persistence.<storage>.users.<name>. Apps may share a path;
  # impermanence itself refuses one that is listed twice.
  persistenceOf = apps:
    let
      collect = kind: lib.unique (lib.concatMap (app: app.persist.${kind} or [ ]) apps);
    in
    {
      directories = map (path: { directory = lib.removePrefix "/" path; mode = "0700"; }) (collect "directories");
      files = map (lib.removePrefix "/") (collect "files");
    };

  mkSandboxed =
    { package
    , name ? package.pname
    , executableName ? package.meta.mainProgram or package.pname or name
    , binPath ? "bin/${executableName}"
    , configDir ? name
    , presets ? [ ]
    , homeBinds ? { }
    , persist ? { }
    , extraPackages ? [ ]
    , envPassthrough ? [ ]
    , waitFor ? null
    , disableMangoHud ? false
    , extraPerms ? { }
    , pathBinding ? null
    , separateUser ? null
    , beforeStart ? null
    , resourceLimits ? null
    , recordAs ? null
    , extraBinNames ? [ ]
    , exportDesktopFiles ? true
    , desktopFile ? null
    , displayName ? null
    , icon ? null
    , wmClass ? null
    }:
    assert lib.assertMsg
      (pathBinding == null || pathBinding == "dir" || pathBinding == "file")
      "mkSandboxed (${name}): pathBinding must be null, \"dir\", or \"file\" (got: ${builtins.toJSON pathBinding})";
    assert lib.assertMsg
      (separateUser == null || (pathBinding == null && resourceLimits == null
        && !lib.any (preset: lib.elem preset presets) [ "portals" "x11" ]))
      "mkSandboxed (${name}): separateUser cannot be combined with pathBinding, resourceLimits or the portals and x11 presets";
    assert lib.assertMsg (separateUser == null || hostUser != null)
      "mkSandboxed (${name}): separateUser needs to know the desktop user; set programs.nixbox.user";
    # /var/lib/sandboxed is persisted as a whole.
    assert lib.assertMsg (separateUser == null || persist == { })
      "mkSandboxed (${name}): an app with separateUser keeps all its data already; remove persist";
    assert lib.assertMsg (lib.all validPersistPath (persistDirectories persist ++ persistFiles persist))
      "mkSandboxed (${name}): persist takes paths below $HOME such as \"/.config/${name}\" (got: ${builtins.toJSON persist})";
    let
      appId = "com.sandboxed.${name}";
      entryName = baseNameOf binPath;

      selected = selectPresets { inherit name appId presets; };
      passthroughKeys = lib.unique (base.passthrough ++ envPassthrough);

      # First process inside the sandbox. Tools tell "unset" from "empty":
      # an empty TZ means UTC, an empty driver override disables the default
      # one, an empty DISABLE_MANGOHUD still disables it. `env` removes
      # them: bash's own `unset` of an LC_* variable re-reads the locale
      # and warns whenever that locale is not installed.
      entry = pkgs.writeShellScriptBin entryName ''
        drop=()
        for key in ${toString passthroughKeys}; do
          if [ -z "''${!key:-}" ]; then
            drop+=(-u "$key")
          fi
        done
        ${if waitFor == null then ''
        exec ${pkgs.coreutils}/bin/env "''${drop[@]}" ${package}/${binPath} "$@"
        '' else ''
        status=0
        ${pkgs.coreutils}/bin/env "''${drop[@]}" ${package}/${binPath} "$@" || status=$?
        while ${pkgs.procps}/bin/pgrep ${lib.escapeShellArgs waitFor} >/dev/null; do
          ${pkgs.coreutils}/bin/sleep 1
        done
        exit "$status"
        ''}
      '';

      separate = mkSeparateUser ({
        inherit name appId configDir nixpakLauncher;
        homeBinds = { rw = homeBinds.rw or [ ]; ro = homeBinds.ro or [ ]; };
      } // lib.optionalAttrs (hostUser != null) { inherit hostUser; } // separateUser);

      sandbox = mkNixPak {
        config = {
          imports = [
            (base.mkBase {
              inherit appId entry configDir extraPackages passthroughKeys;
              entryBinPath = "bin/${entryName}";
              homeBinds = {
                rw = lib.unique (persistDirectories persist ++ homeBinds.rw or [ ]);
                ro = homeBinds.ro or [ ];
              };
              homeFiles = persistFiles persist;
            })
            extraPerms
          ]
          ++ selected.modules
          ++ lib.optional disableMangoHud { bubblewrap.env.DISABLE_MANGOHUD = "1"; }
          ++ lib.optional (separateUser != null) (
            { sloth, ... }:
            let bus = sloth.concat' sloth.runtimeDir "/session-bus"; in
            {
              # The session launcher runs the bus proxy, with these policies.
              dbus.enable = false;
              bubblewrap.package = separate.bubblewrap;
              bubblewrap.bind.rw = [ [ (sloth.env "SANDBOX_SESSION_BUS_SOCKET") bus ] ];
              bubblewrap.env.DBUS_SESSION_BUS_ADDRESS = sloth.concat' "unix:path=" bus;
            }
          )
          ++ lib.optional (pathBinding != null) (
            { sloth, ... }:
            {
              # Fixed-size slot list: the path-binding launcher exports
              # SANDBOX_PATH_<i> for each path, the rest name a source that
              # does not exist and are skipped. Device binds, so a path
              # named on the command line is applied last: visible under
              # /tmp, and writable inside a static read-only bind.
              bubblewrap.bind.dev = builtins.genList
                (i: sloth.envOr "SANDBOX_PATH_${toString i}" unusedSlotPath)
                maxPathSlots;
            }
          );
        };
      };

      nixpakLauncher = "${sandbox.config.script}/bin/${entryName}";

      launcher = mkLauncher {
        inherit name appId beforeStart resourceLimits;
        # An app with its own user has a service for every start.
        recordAs = if separateUser == null then recordAs else null;
        homeFiles = persistFiles persist;
        inherit (selected.launcher) wayland x11 sound portals systemBusTalk;
        target = if separateUser == null then nixpakLauncher else separate.client;
        sessionBusArgs = if separateUser == null then null else sandbox.config.dbus.args;
        handoff = if separateUser == null then null else separate.handoff;
        scratchBase = if separateUser == null then null else "${separate.runDir}/session";
      };

      entryPoint =
        if pathBinding != null
        then mkPathBindingLauncher { inherit name pathBinding; innerEntry = "${launcher}"; }
        else launcher;

      desktopEntryArgs = lib.escapeShellArgs (
        lib.optionals (displayName != null) [ "--name" displayName ]
        ++ lib.optionals (wmClass != null) [ "--wm-class" wmClass ]
      );
    in
    pkgs.runCommand "${name}-sandboxed"
      {
        nativeBuildInputs = [ pkgs.desktop-file-utils pkgs.python3 ];
        passthru = {
          inherit appId;
          sandboxName = name;
          # The script that carries the bubblewrap and D-Bus proxy arguments;
          # the tests read them from here.
          inherit nixpakLauncher;
          # Which device nodes the computer has to offer (devices.nix).
          inherit presets;
          # Its client would talk to the real app, with the user's own data.
          nixboxTrial = separateUser == null;
          persist = {
            directories = persistDirectories persist;
            files = persistFiles persist;
          };
        } // lib.optionalAttrs (separateUser != null) { inherit (separate) module; };
      }
      ''
        mkdir -p $out/bin
        ln -s ${entryPoint} $out/bin/${name}

        for extraBin in ${toString extraBinNames}; do
          ln -s $out/bin/${name} $out/bin/$extraBin
        done
        ${lib.optionalString exportDesktopFiles ''

        if [ -d "${package}/share/icons" ]; then
          mkdir -p $out/share
          ln -s ${package}/share/icons $out/share/icons
        fi
        ${lib.optionalString (icon != null) ''
          install -Dm644 ${icon} "$out/share/pixmaps/${name}.svg"
        ''}

        entries=()
        ${if desktopFile != null then ''
          entries+=("${package}/share/applications/${desktopFile}")
        '' else ''
          for candidate in ${package}/share/applications/*.desktop; do
            [ -e "$candidate" ] || continue
            # Portal and compatibility duplicates are marked hidden.
            if grep -q '^NoDisplay=true' "$candidate"; then
              continue
            fi
            entries+=("$candidate")
          done
        ''}
        if [ "''${#entries[@]}" -gt 1 ]; then
          echo "mkSandboxed (${name}): the package has several desktop entries; pick one with desktopFile:" >&2
          printf '  %s\n' "''${entries[@]##*/}" >&2
          exit 1
        fi
        if [ "''${#entries[@]}" -eq 1 ]; then
          # Named after the appId, the identity portals see for this sandbox.
          python3 ${./desktop-entry.py} "''${entries[0]}" "${appId}.desktop" \
            --exec "$out/bin/${name}" ${desktopEntryArgs} ${
              lib.optionalString (icon != null) ''--icon "$out/share/pixmaps/${name}.svg"''
            }
          desktop-file-install --dir="$out/share/applications" "${appId}.desktop"
        fi
        ''}
      '';
in
{
  inherit mkPathBindingLauncher mkSandboxed persistenceOf sandboxedXdgUtils;
  inherit (base) systemTrustPaths;
}
