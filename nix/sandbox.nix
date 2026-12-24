# programs.nixbox.sandbox: a sandbox for windowed apps that works as it is, and
# programs.nixbox.impermanence for a home folder that is emptied at boot.
#
# The sandbox itself is in nix/sandbox/. This file makes one for every app from
# its app.json, joined by an optional sandbox.nix beside it, and gives the
# system what sandboxed apps need of it.
{ nixpak }:

{ config, options, lib, pkgs, ... }:

let
  cfg = config.programs.nixbox;
  root = cfg.source + "/${cfg.addedApps.directory}";
  builtIn = cfg.enable && cfg.sandbox.enable;

  sandboxing = import ./sandbox { inherit pkgs nixpak; hostUser = cfg.user; };
  # Those in this sandbox, not in one of the user's own.
  installed = lib.filter (app: app ? nixpakLauncher)
    (map (app: app.installed) (lib.filter (app: app.install) (lib.attrValues config.system.build.addedApps)));
  uses = preset: lib.any (app: lib.elem preset app.presets) installed;
  # Apps with `separateUser` bring a system user and services.
  separate = lib.filter (app: app ? module) installed;
  ofSeparate = part: lib.mkMerge (map (app: app.module.${part}) separate);

  hasImpermanence = options ? environment.persistence;
  fromSandboxes = sandboxing.persistenceOf installed;

  mkSandbox = { id, package, command, name, presets, folders, configDir, dataDirs, desktopFile ? null }:
    let
      file = root + "/${id}/sandbox.nix";
      special = lib.optionalAttrs (builtins.pathExists file)
        (import file { inherit config lib pkgs id package presets folders; });
      inHome = map (folder: "/${folder}");
      # An added app is started by its id.
      otherName = lib.optional (special.name or id != id) id;
    in
    sandboxing.mkSandboxed ({
      inherit package configDir desktopFile;
      name = id;
      binPath = "bin/${command}";
      displayName = name;
      recordAs = if cfg.activity.enable then id else null;
    } // special // {
      presets = presets ++ special.presets or [ ];
      extraBinNames = otherName ++ special.extraBinNames or [ ];
      homeBinds = special.homeBinds or { } // {
        rw = inHome folders ++ special.homeBinds.rw or [ ];
      };
    } // lib.optionalAttrs (special.separateUser or null == null) {
      persist = special.persist or { } // {
        directories = inHome (lib.optional (configDir != null) ".config/${configDir}" ++ dataDirs)
          ++ special.persist.directories or [ ];
      };
    });
in
{
  options.programs.nixbox = {
    user = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default =
        let people = lib.attrNames (lib.filterAttrs (_: user: user.isNormalUser) config.users.users);
        in if lib.length people == 1 then lib.head people else null;
      defaultText = lib.literalMD "the only normal user, if there is just one";
      example = "alice";
      description = "Who uses the apps. Game controllers and security keys in sandboxes, and `impermanence`, need to know.";
    };

    sandbox.enable = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Run apps with windows in Nixbox's own sandbox, unless
        `addedApps.sandbox` names another one.
      '';
    };

    impermanence = {
      enable = lib.mkEnableOption ''
        keeping Nixbox's history and the data of the apps when the home folder is
        emptied at boot. Needs the module of github:nix-community/impermanence'';
      root = lib.mkOption {
        type = lib.types.str;
        default = "/persist";
        description = "Where the data is really kept: a name in `environment.persistence`.";
      };
    };
  };

  config = lib.mkMerge [
    (lib.mkIf builtIn {
      programs.nixbox.addedApps = {
        sandbox = lib.mkDefault mkSandbox;
        permissions = lib.mapAttrs (_: lib.mkDefault) {
          host-network = "the internet, and every service on this computer; use it instead of network";
          discovery = "finding printers and other devices in the local network";
          secrets = "all passwords saved in the login keyring";
          accounts = "the names of the user accounts on this computer";
          u2f = "security keys and smart cards";
          kvm = "hardware acceleration for virtual machines";
        };
      };
      users = ofSeparate "users";
      systemd = ofSeparate "systemd";
      assertions = [
        {
          assertion = cfg.user != null || !(uses "controller" || uses "u2f");
          message = "programs.nixbox.user: say who uses the apps, for those with the controller or u2f permission";
        }
      ];
    })
    (lib.mkIf (builtIn && cfg.user != null) (import ./sandbox/devices.nix {
      inherit lib pkgs;
      inherit (cfg) user;
      controllers = uses "controller";
      securityKeys = uses "u2f";
    }))
    (lib.mkIf (cfg.enable && cfg.impermanence.enable) ({
      programs.nixbox.persistRoot = lib.mkDefault cfg.impermanence.root;
      assertions = [
        {
          assertion = hasImpermanence;
          message = "programs.nixbox.impermanence needs the module of github:nix-community/impermanence";
        }
        {
          assertion = cfg.user != null;
          message = "programs.nixbox.impermanence: set programs.nixbox.user";
        }
      ];
    } // lib.optionalAttrs hasImpermanence {
      environment.persistence.${cfg.impermanence.root} = {
        directories = lib.optional (separate != [ ]) "/var/lib/sandboxed";
        users = lib.optionalAttrs (cfg.user != null) {
          ${cfg.user} = {
            directories = lib.unique (
              map (directory: { inherit directory; mode = "0700"; }) ([ ".local/state/nixbox" ] ++ cfg.addedApps.dataDirectories)
              ++ fromSandboxes.directories
            );
            inherit (fromSandboxes) files;
          };
        };
      };
    }))
  ];
}
