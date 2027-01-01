# The apps you manage with Nixbox.
#
# Every folder in `addedApps.directory` is one app: `app.json` says where it
# comes from and what it may access, `package.nix` how to install the release
# file. The version is in the `pins` file. Both files are written by
# src/changes/apps/, which also checks them, and can be edited by hand.
#
# An app of `"type": "nixpkgs"` has no pin: its version is the one of the
# system's nixpkgs. Its package.nix is optional, for changes to the package.
#
# Windowed apps run in the sandbox that `addedApps.sandbox` makes, with exactly
# the presets and folders that app.json lists, unless it says `"sandbox": false`.
# Terminal tools run natively.
#
# An app is installed only on the systems it is made for: those in its package's
# `meta.platforms` and, for a release file, with a file in `asset` or `assets`.
#
# A folder without an app.json is a package of the user's own: it is neither
# installed nor updated from here.
#
# The rest of the configuration finds the packages in `pkgs.addedApps.<id>`,
# without a sandbox. A set of its own: an app called like a package of nixpkgs
# must not replace that for everything that depends on it.
{ config, lib, pkgs, ... }:

let
  cfg = config.programs.nixbox;
  root = cfg.source + "/${cfg.addedApps.directory}";
  packageIds = lib.optionals (builtins.pathExists root)
    (lib.attrNames (lib.filterAttrs (_: type: type == "directory") (builtins.readDir root)));
  ids = lib.filter (id: builtins.pathExists (root + "/${id}/app.json")) packageIds;
  pins = lib.importJSON (cfg.source + "/${cfg.pins}");

  describe = id: lib.importJSON (root + "/${id}/app.json");

  fromNixpkgs = id: (describe id).type or "github" == "nixpkgs";

  # The release file for a system. `asset` and the pin's own hash are for x86_64-linux;
  # those for others are in `assets` and `hashes`.
  assetOf = system: app: app.assets.${system} or (if system == "x86_64-linux" then app.asset or null else null);
  isReleasedFor = system: id:
    let
      app = describe id;
      pin = pins.${id};
      hasHash = if system == "x86_64-linux" then pin ? hash || pin ? sha256 else pin ? hashes.${system};
    in
    {
      github = assetOf system app != null && hasHash;
      claude-code = hasHash;
    }.${app.type or "github"} or true;

  # The release file, as src/sources/ pins it.
  sourceOf = pkgs: id:
    let
      app = describe id;
      pin = pins.${id};
      fill = builtins.replaceStrings [ "{v}" ] [ pin.version ];
      type = app.type or "github";
      inherit (pkgs.stdenv.hostPlatform) system;
      perSystem = lib.elem type [ "github" "claude-code" ] && system != "x86_64-linux";
      hash =
        if perSystem then { hash = pin.hashes.${system} or (throw "added app ${id}: no release for ${system} is pinned"); }
        else { ${if pin ? hash then "hash" else "sha256"} = pin.hash or pin.sha256; };
      asset = assetOf system app;
      nodeName = { x86_64-linux = "linux-x64"; aarch64-linux = "linux-arm64"; }.${system} or (throw "added app ${id}: no release for ${system}");
      owner = lib.splitString "/" app.repo;
      extension = lib.splitString "." app.extension;
    in
    {
      src = if type == "source" then pkgs.fetchFromGitHub ({
        owner = lib.elemAt owner 0;
        repo = lib.elemAt owner 1;
      } // (if pin ? rev then { inherit (pin) rev; } else { tag = fill (app.tag or "v{v}"); }) // hash)
      else pkgs.fetchurl ({
        url = {
          github = "https://github.com/${app.repo}/releases/download/${fill (app.tag or "v{v}")}/${fill (if asset == null then throw "added app ${id}: no release for ${system}" else asset)}";
          npm = "https://registry.npmjs.org/${id}/-/${id}-${pin.version}.tgz";
          claude-code = "https://downloads.claude.ai/claude-code-releases/${pin.version}/${nodeName}/claude.zst";
          vscode = "https://marketplace.visualstudio.com/_apis/public/gallery/publishers/${lib.elemAt extension 0}/vsextensions/${lib.elemAt extension 1}/${pin.version}/vspackage";
          page = app.page + fill app.asset;
        }.${type} or (throw "added app ${id}: unknown type ${type}");
      } // hash // lib.optionalAttrs (type == "vscode") {
        curlOptsList = [ "--compressed" ]; # it is sent compressed even when not asked to
      });
      extraFiles = lib.mapAttrs
        (name: path: pkgs.fetchurl {
          url = "https://raw.githubusercontent.com/${app.repo}/${pin.rev or (fill (app.tag or "v{v}"))}/${path}";
          hash = pin.${name};
        })
        (app.extraFiles or { });
    };

  # Each package.nix takes what it needs of these.
  packageOf = pkgs: id:
    let
      file = root + "/${id}/package.nix";
      attribute = (describe id).attribute or id;
      package = import file;
      release = lib.optionalAttrs (lib.elem id ids && !fromNixpkgs id) {
        inherit (sourceOf pkgs id) src extraFiles;
        pin = pins.${id};
        inherit (pins.${id}) version;
      };
    in
    if lib.elem id ids && fromNixpkgs id && !builtins.pathExists file
    then lib.attrByPath (lib.splitString "." attribute) (throw "added app ${id}: nixpkgs has no package ${attribute}") pkgs
    else pkgs.callPackage package (builtins.intersectAttrs (lib.functionArgs package) release);

  load = id:
    let
      app = describe id;
      src = if fromNixpkgs id then package else (sourceOf pkgs id).src;
      package = pkgs.addedApps.${id};
      supported = (fromNixpkgs id || isReleasedFor pkgs.stdenv.hostPlatform.system id)
        && lib.meta.availableOn pkgs.stdenv.hostPlatform package;
      gui = app.kind == "gui";
      confined = gui && app.sandbox or true;
      sandboxed = presets:
        if cfg.addedApps.sandbox == null
        then throw "added app ${id} opens windows; set programs.nixbox.addedApps.sandbox, or \"sandbox\": false in its app.json"
        else cfg.addedApps.sandbox ({
          inherit id package presets;
          inherit (app) name command folders dataDirs;
          configDir = if app.configDir == "" then null else app.configDir;
        } // lib.optionalAttrs (app ? desktopFile) { inherit (app) desktopFile; });
    in
    {
      inherit src package;
      install = app.install or true && supported && !(lib.elem id cfg.addedApps.exclude);
      dataDirs = lib.optional (app.configDir != "") ".config/${app.configDir}" ++ app.dataDirs;
      version = if fromNixpkgs id then lib.getVersion package else pins.${id}.version;
      installed =
        assert lib.assertMsg (lib.elem (app.category or "Other") (import ./categories.nix))
          "${cfg.addedApps.directory}/${id}/app.json: category must be one of ${toString (import ./categories.nix)}";
        assert lib.assertMsg (fromNixpkgs id || lib.getName package == id) "${cfg.addedApps.directory}/${id}: the package must be called \"${id}\" (pname), not \"${lib.getName package}\"";
        if confined then sandboxed app.presets
        else package;

      # What the release file holds, for writing package.nix. Unpacked here
      # because a build can reach neither the home folder nor the network.
      inspect = pkgs.runCommand "${id}-contents"
        {
          nativeBuildInputs = with pkgs; [ dpkg unzip zstd xz squashfsTools binutils file ];
        }
        "${cfg.package}/libexec/nixbox-inspect ${src} > $out";

      # Starts the app in its sandbox on a hidden screen, before the user has
      # agreed to its permissions: without sound, camera or devices.
      trial = if !confined || !((sandboxed app.presets).nixboxTrial or true) then pkgs.writeText "${id}-no-trial" "" else
      pkgs.writeShellScript "${id}-trial" ''
        export PATH=${lib.makeBinPath [ pkgs.sway pkgs.bash pkgs.dbus pkgs.systemd pkgs.coreutils ]}:/run/wrappers/bin
        export TRY_DATA_DIRS=${pkgs.xdg-desktop-portal}/share
        exec ${cfg.package}/libexec/nixbox-try \
          ${sandboxed (lib.subtractLists [ "audio" "microphone" "webcam" "usb" "bluetooth" "controller" ] app.presets)}/bin/${id}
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
          if [ "$count" != 1 ] && ${lib.boolToString (!(app ? desktopFile))}; then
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
  options.programs.nixbox.addedApps = {
    directory = lib.mkOption {
      type = lib.types.str;
      default = "added-apps";
      description = "Folder of the flake that holds the apps, a folder each.";
    };
    exclude = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      example = [ "steam-helper" ];
      description = "Added apps that this computer does not install, when several computers share the folder.";
    };
    sandbox = lib.mkOption {
      type = lib.types.nullOr (lib.types.functionTo lib.types.package);
      default = null;
      example = lib.literalExpression "{ id, package, command, name, presets, folders, configDir, dataDirs }: mySandbox { ... }";
      description = ''
        Wraps a windowed app in a sandbox. The result must have
        `bin/<id>` and allow nothing beyond what it is given. Without it, only
        terminal programs and apps with `"sandbox": false` in their app.json
        can be added. The README describes the arguments.
      '';
    };
    permissions = lib.mkOption {
      type = lib.types.attrsOf lib.types.str;
      default = { };
      example = { secrets = "your saved passwords, in the login keyring"; };
      description = ''
        Further presets that `sandbox` understands, with what each one allows.
        Nixbox offers them as switches. An assistant can never ask for them.
      '';
    };
    dataDirectories = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      readOnly = true;
      description = "Folders of the home folder in which added apps keep their data, for example for impermanence.";
    };
  };

  config = lib.mkMerge [
    { programs.nixbox.addedApps.dataDirectories = lib.optionals cfg.enable (lib.concatMap (app: app.dataDirs) (lib.attrValues apps)); }
    (lib.mkIf cfg.enable {
      nixpkgs.overlays = [ (final: _: { addedApps = lib.genAttrs packageIds (packageOf final); }) ];
      environment.systemPackages = map (app: app.installed) (lib.filter (app: app.install) (lib.attrValues apps));
      # For src/changes/apps/writer.rs: added apps by step.
      system.build.addedApps = apps;
    })
  ];
}
