# Apps added from the window ("Add from GitHub") or with `app-updates add`.
#
# Every folder in `addedApps.directory` is one app: `app.json` says where its
# releases are and what it may access, `package.nix` how to install the release
# file. The version is in the `pins` file. Both files are written by
# app_updates/add.py, which also checks them, and can be edited by hand.
#
# Windowed apps run in the sandbox that `addedApps.sandbox` makes, with exactly
# the presets and folders that app.json lists. Terminal tools run natively.
{ config, lib, pkgs, ... }:

let
  cfg = config.programs.app-updates;
  root = cfg.source + "/${cfg.addedApps.directory}";
  ids = lib.optionals (builtins.pathExists root)
    (lib.attrNames (lib.filterAttrs (_: type: type == "directory") (builtins.readDir root)));
  pins = lib.importJSON (cfg.source + "/${cfg.pins}");

  load = id:
    let
      app = lib.importJSON (root + "/${id}/app.json");
      pin = pins.${id};
      fill = builtins.replaceStrings [ "{v}" ] [ pin.version ];
      src = pkgs.fetchurl {
        url = "https://github.com/${app.repo}/releases/download/${fill app.tag}/${fill app.asset}";
        inherit (pin) hash;
      };
      package = pkgs.callPackage (root + "/${id}/package.nix") { inherit src; inherit (pin) version; };
      gui = app.kind == "gui";
      sandboxed = presets:
        if cfg.addedApps.sandbox == null
        then throw "added app ${id} opens windows; set programs.app-updates.addedApps.sandbox"
        else cfg.addedApps.sandbox {
          inherit id package presets;
          inherit (app) name command folders dataDirs;
          configDir = if app.configDir == "" then null else app.configDir;
        };
    in
    {
      inherit src package;
      dataDirs = lib.optional (app.configDir != "") ".config/${app.configDir}" ++ app.dataDirs;
      installed =
        assert lib.assertMsg (package.pname == id) "${cfg.addedApps.directory}/${id}: pname must be \"${id}\"";
        if gui then sandboxed app.presets
        else package;

      # What the release file holds, for writing package.nix. Unpacked here
      # because a build can reach neither the home folder nor the network.
      inspect = pkgs.runCommand "${id}-contents"
        {
          nativeBuildInputs = with pkgs; [ dpkg unzip zstd xz squashfsTools binutils file python3 ];
        }
        "python3 ${./inspect_release.py} ${src} > $out";

      # Starts the app in its sandbox on a hidden screen, before the user has
      # agreed to its permissions: without sound, camera or devices.
      trial = if !gui then pkgs.writeText "${id}-no-trial" "" else
      pkgs.writeShellScript "${id}-trial" ''
        export PATH=${lib.makeBinPath [ pkgs.sway pkgs.bash pkgs.dbus pkgs.systemd pkgs.coreutils ]}:/run/wrappers/bin
        export TRY_PYTHON=${pkgs.python3}/bin/python3 TRY_DATA_DIRS=${pkgs.xdg-desktop-portal}/share
        exec ${pkgs.python3}/bin/python3 -I ${./try_app.py} \
          ${sandboxed (lib.subtractLists [ "audio" "webcam" "usb" "bluetooth" "controller" ] app.presets)}/bin/${id}
      '';

      # Whether the installed program starts. No network, home or display of
      # the user's: it runs in a build. Only a program that cannot load fails.
      check = pkgs.runCommand "${id}-check" { nativeBuildInputs = [ pkgs.xvfb-run ]; } ''
        export HOME=$TMPDIR/home XDG_RUNTIME_DIR=$TMPDIR/run
        mkdir -m 700 -p "$HOME" "$XDG_RUNTIME_DIR"
        program=${package}/bin/${app.command}
        if [ ! -x "$program" ]; then
          echo "bin/${app.command} is missing. bin holds:"; ls ${package}/bin || true
          exit 1
        fi
        ${lib.optionalString gui ''
          # grep -L answers 1 when it lists a file, which pipefail would take for a failure.
          count=$( (grep -Ls '^NoDisplay=true' ${package}/share/applications/*.desktop || true) | wc -l)
          if [ "$count" != 1 ]; then
            echo "share/applications must hold exactly one visible desktop entry, found $count"
            exit 1
          fi
        ''}
        code=0
        ${if gui
          then "timeout 12 xvfb-run -a \"$program\" > log 2>&1 || code=$?"
          else "timeout 12 \"$program\" --version > log 2>&1 < /dev/null || code=$?"}
        head -c 6000 log
        if [ "$code" = 126 ] || [ "$code" = 127 ] || grep -qE \
          'error while loading shared libraries|cannot open shared object file|symbol lookup error|version .GLIBC.* not found|command not found|required file not found|NoWaylandLib|Library.*could not be loaded' log; then
          echo "The program does not start (exit code $code)."
          exit 1
        fi
        touch $out
      '';
    };

  apps = lib.genAttrs ids load;
in
{
  options.programs.app-updates.addedApps = {
    directory = lib.mkOption {
      type = lib.types.str;
      default = "added-apps";
      description = "Folder of the flake for apps added from their GitHub page.";
    };
    sandbox = lib.mkOption {
      type = lib.types.nullOr (lib.types.functionTo lib.types.package);
      default = null;
      example = lib.literalExpression "{ id, package, command, name, presets, folders, configDir, dataDirs }: mySandbox { ... }";
      description = ''
        Wraps a windowed app in a sandbox. The result must have
        `bin/<id>` and allow nothing beyond what it is given. Without it, only
        terminal programs can be added. The README describes the arguments.
      '';
    };
    dataDirectories = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      readOnly = true;
      description = "Folders of the home folder in which added apps keep their data, for example for impermanence.";
    };
  };

  config = lib.mkMerge [
    { programs.app-updates.addedApps.dataDirectories = lib.optionals cfg.enable (lib.concatMap (app: app.dataDirs) (lib.attrValues apps)); }
    (lib.mkIf cfg.enable {
      environment.systemPackages = map (app: app.installed) (lib.attrValues apps);
      # For app_updates/add.py: added apps by step.
      system.build.addedApps = apps;
    })
  ];
}
