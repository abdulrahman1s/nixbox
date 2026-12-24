# The module in a small system: what it generates, and that the program reads it.
{ self, nixpkgs, pkgs }:

let
  configure = settings: (nixpkgs.lib.nixosSystem {
    inherit (pkgs.stdenv.hostPlatform) system;
    modules = [
      self.nixosModules.default
      {
        boot.isContainer = true;
        system.stateVersion = "26.05";
        networking.hostName = "example";
        programs.app-updates = { enable = true; flake = "~/nixos"; source = ./example; } // settings;
      }
    ];
  }).config;
  claude = { type = "claude-code"; id = "claude"; name = "Claude Code"; package = "claude-code"; repo = "anthropics/claude-code"; };

  config = configure {
    apps = [ claude ];
    persistRoot = "/persist";
    system = { enable = true; branch = "trunk"; };
    addedApps.sandbox = { id, presets, configDir, ... }: pkgs.writeShellScriptBin id "echo ${configDir} ${toString presets}";
  };
  etc = config.environment.etc;
  apps = config.system.build.addedApps;
  failures = settings: map (entry: entry.message) (builtins.filter (entry: !entry.assertion) (configure settings).assertions);
in
assert config.programs.app-updates.addedApps.dataDirectories
  == [ ".config/hello-tool" ".local/share/hello-tool" ".config/hello-window" ".local/share/hello-window" ];
assert failures { apps = [ claude ]; } == [ ];
assert builtins.length (failures { apps = [ (claude // { id = "unknown"; }) ]; }) == 1;
assert builtins.length (failures { apps = [ claude claude ]; }) == 1;
# A windowed app never runs without a sandbox.
assert !(builtins.tryEval (configure { }).system.build.addedApps.hello-window.installed.drvPath).success;

pkgs.runCommand "app-updates-module-check" { nativeBuildInputs = [ pkgs.python3 pkgs.jq ]; } ''
  set -euo pipefail
  test "$(${apps.hello-window.installed}/bin/hello-window)" = "hello-window wayland audio"
  test "${apps.hello-tool.installed.pname}" = hello-tool
  # The hidden trial leaves out what the user has not agreed to yet.
  grep -q hello-window ${apps.hello-window.trial}

  cp ${etc."app-updates/installed.json".source} installed.json
  jq -e '. == {"claude": "2.0.0", "hello-tool": "1.0", "hello-window": "1.0"}' installed.json
  export APP_UPDATES_CONFIG=${etc."app-updates/config.json".source} PYTHONPATH=${../.} PYTHONDONTWRITEBYTECODE=1
  python3 - <<'END'
  from pathlib import Path
  from app_updates import engine, github, sources
  from app_updates.settings import SETTINGS
  sources.register(Path("${./example}"))
  assert [app.id for app in sources.APPS] == ["claude", "hello-tool", "hello-window"]
  assert sources.PIN_FILES == ("app-updates/versions.json",)
  assert engine.repo_path() == Path.home() / "nixos"
  assert 'nixosConfigurations."example"' in engine.SYSTEM_ATTR
  assert SETTINGS.sandbox and SETTINGS.persistRoot == "/persist" and github.branch() == "trunk"
  END
  touch $out
''
