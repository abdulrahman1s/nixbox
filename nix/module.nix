# programs.nixbox: installs the program and tells it about this
# configuration, through /etc/nixbox/config.json (src/config/settings.rs).
{ config, lib, pkgs, ... }:

let
  inherit (lib) mkOption mkEnableOption types;
  cfg = config.programs.nixbox;

  nullable = type: description: mkOption { type = types.nullOr type; default = null; inherit description; };
  readPins = file: lib.importJSON (cfg.source + "/${file}");
  pins = lib.optionalAttrs (cfg.sharedPins != null) (readPins cfg.sharedPins) // readPins cfg.pins;

  app = types.submodule {
    options = {
      id = mkOption { type = types.str; description = "The app's key in the versions file. For `npm`, also the name of the npm package."; };
      type = mkOption {
        type = types.enum [ "github" "source" "npm" "vscode" "page" "claude-code" "chatgpt" ];
        default = "github";
        description = "Where releases are published.";
      };
      name = mkOption { type = types.str; description = "Name shown to the user."; };
      summary = mkOption { type = types.str; default = ""; description = "What the app is, in a few words."; };
      category = mkOption {
        type = types.enum (import ./categories.nix);
        default = "Other";
        description = "The group in which the app is listed.";
      };
      pins = mkOption {
        type = types.enum [ "shared" "local" ];
        default = "shared";
        description = "Which versions file holds the pin. Both are the same file unless `sharedPins` is set.";
      };
      package = nullable types.str "The package's pname, when it differs from `id`.";
      icon = nullable types.str "Icon theme name.";
      aliases = mkOption { type = types.listOf types.str; default = [ ]; description = "Other names for the command line."; };
      hidden = mkOption { type = types.bool; default = false; description = "Pinned, but not installed on this computer."; };
      repo = nullable types.str "GitHub repository, as `owner/name`.";
      tag = nullable types.str "Release tag; `{v}` is the version. Default: `v{v}`.";
      asset = nullable types.str "Name of the release file; `{v}` is the version.";
      assets = nullable (types.attrsOf types.str) "The same for other systems than x86_64-linux: `{ aarch64-linux = \"file-{v}-arm64.tar.gz\"; }`. Their hashes are in the pin's `hashes`.";
      follow = nullable (types.enum [ "releases" "commits" ]) "For `source`: whether every commit is a new version. Default: releases.";
      extension = nullable types.str "For `vscode`: the extension, as `publisher.name`.";
      page = nullable types.str "For `page`: address of a web page that links to `asset`, with a slash at the end.";
      pattern = nullable types.str "Regular expression of the versions to consider.";
      listTags = nullable types.bool "Look for the newest version among all tags, for a repository that releases several products.";
      allNotes = nullable types.bool "Show the notes of every release since the installed one. Default: true.";
      extraFiles = nullable (types.attrsOf types.str) "Files of the tagged source to pin as well: `{ pinField = \"path/in/repo\"; }`.";
    };
  };

  # Only what applies: an npm app has no `asset`.
  appSettings = info: lib.filterAttrs (_: value: value != null) info;
in
{
  imports = [ ./added-apps.nix ];

  options.programs.nixbox = {
    enable = mkEnableOption "Nixbox";
    package = mkOption {
      type = types.package;
      default = pkgs.callPackage ./package.nix { };
      defaultText = lib.literalExpression "pkgs.callPackage ./package.nix { }";
      description = "The package to install.";
    };
    flake = mkOption {
      type = types.str;
      example = "/home/alice/nixos";
      description = "The Git checkout of your NixOS configuration. Nixbox edits it after an installation. `~` is the user's home folder.";
    };
    source = mkOption {
      type = types.path;
      example = lib.literalExpression "./.";
      description = "The same configuration as a Nix path, to read the versions this system is built with.";
    };
    configuration = mkOption {
      type = types.str;
      default = config.networking.hostName;
      defaultText = lib.literalExpression "config.networking.hostName";
      description = "Which `nixosConfigurations` entry of the flake this computer uses.";
    };
    pins = mkOption {
      type = types.str;
      default = "nixbox/versions.json";
      description = "Versions file for this computer's pins, relative to the flake. Added apps are pinned here.";
    };
    sharedPins = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "A second versions file that is also refreshed elsewhere, such as by a nightly job with `nixbox-pin`.";
    };
    apps = mkOption {
      type = types.listOf app;
      default = [ ];
      description = "The apps that are pinned to their own release.";
    };
    persistRoot = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "/persist";
      description = "Where kept data really is, when the home folder is emptied at boot. Deleting an app's settings deletes them there too.";
    };

    activity = {
      enable = mkEnableOption ''
        a history of what apps use: screen time, processor, memory, internet,
        disk, and when they used the camera, the microphone and other devices.
        It is kept on this computer only'';
      keepDays = mkOption { type = types.ints.positive; default = 90; description = "After how many days it is forgotten."; };
    };

    system = {
      enable = mkEnableOption "updating the whole system to the newest commit of the configuration on GitHub";
      repo = nullable types.str "GitHub repository, as `owner/name`. Default: the checkout's `origin`.";
      branch = mkOption { type = types.str; default = "main"; description = "The branch to follow; the checkout must be on it."; };
      cache = nullable types.str "Address of the binary cache your CI fills, exactly as in `nix.settings.substituters`.";
      cacheDigest = mkOption {
        type = types.str;
        default = "ci/flake-lock-hash";
        description = "Where in `cache` CI leaves the SHA-256 (hex) of the `flake.lock` it has completely built.";
      };
      cacheWorkflow = nullable types.str "File name of the GitHub workflow that fills the cache.";
      updateWorkflow = nullable types.str "File name of the GitHub workflow that moves `flake.lock`.";
      prefetched = nullable types.str "Folder in which a background job of yours leaves `rev`, a commit it downloaded already, and `status`.";
      prefetchedSystem = nullable types.str "Link to the system such a job built. The Security page says which flaws it fixes.";
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = lib.all (info: pins ? ${info.id} || info.hidden) cfg.apps;
        message = "programs.nixbox: no version is pinned for ${lib.concatMapStringsSep ", " (info: info.id) (lib.filter (info: !(pins ? ${info.id}) && !info.hidden) cfg.apps)}";
      }
      {
        assertion = lib.allUnique (map (info: info.id) cfg.apps);
        message = "programs.nixbox.apps: an id is used twice";
      }
      {
        assertion = lib.all (info: !(lib.elem info.type [ "github" "source" "claude-code" ]) || info.repo != null) cfg.apps
          && lib.all (info: info.type != "github" || info.asset != null || info.assets != null) cfg.apps;
        message = "programs.nixbox.apps: an app from GitHub needs `repo` and `asset`";
      }
    ];

    environment.systemPackages = [ cfg.package ];
    # Installing asks for the password through polkit.
    security.polkit.enable = true;

    environment.etc."nixbox/config.json".text = builtins.toJSON {
      inherit (cfg) flake configuration pins sharedPins persistRoot;
      apps = map appSettings cfg.apps;
      addedApps = cfg.addedApps.directory;
      sandbox = cfg.addedApps.sandbox != null;
      inherit (cfg.addedApps) permissions;
      activity = if !cfg.activity.enable then null else {
        inherit (cfg.activity) keepDays;
        # By which names an app is met, and where it takes space.
        apps = lib.mapAttrs
          (_: app: {
            name = app.installed.sandboxName or null;
            package = "${app.installed}";
            data = lib.unique (map (lib.removePrefix "/") (app.dataDirs ++ app.installed.persist.directories or [ ] ++ app.installed.persist.files or [ ]));
          })
          (lib.filterAttrs (_: app: app.install) config.system.build.addedApps);
      };
      system = if cfg.system.enable then removeAttrs cfg.system [ "enable" ] else null;
    };
    systemd.user.services.nixbox-record = lib.mkIf cfg.activity.enable {
      description = "Record what apps use, for Nixbox";
      wantedBy = [ "graphical-session.target" ];
      partOf = [ "graphical-session.target" ];
      after = [ "graphical-session.target" ];
      # swayidle runs its commands with sh; systemctl tells what an app with its own user used.
      path = [ pkgs.bash config.systemd.package config.nix.package ];
      serviceConfig = {
        ExecStart = "${cfg.package}/bin/nixbox-record";
        Restart = "on-failure";
        RestartSec = 30;
        Nice = 19;
        IOSchedulingClass = "idle";
        UMask = "0077";
        # It has no business on the internet.
        RestrictAddressFamilies = [ "AF_UNIX" ];
        NoNewPrivileges = true;
      };
    };
    # The versions this system was built with. The checkout can be ahead of it.
    environment.etc."nixbox/installed.json".text = builtins.toJSON (lib.mapAttrs (_: pin: pin.version) pins
      // lib.mapAttrs (_: app: app.version) config.system.build.addedApps);
  };
}
