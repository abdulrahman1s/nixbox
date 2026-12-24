# The module in a small system: what it generates, and that the program reads it.
{ self, nixpkgs, pkgs, impermanence }:

let
  evaluate = evaluateWith [ ];
  evaluateWith = modules: settings: nixpkgs.lib.nixosSystem {
    inherit (pkgs.stdenv.hostPlatform) system;
    modules = [
      self.nixosModules.default
      {
        boot.isContainer = true;
        system.stateVersion = "26.05";
        networking.hostName = "example";
        programs.nixbox = { enable = true; flake = "~/nixos"; source = ./example; } // settings;
      }
    ] ++ modules;
  };
  configure = settings: (evaluate settings).config;
  claude = { type = "claude-code"; id = "claude"; name = "Claude Code"; category = "AI"; package = "claude-code"; repo = "anthropics/claude-code"; };

  system = evaluate {
    apps = [ claude ];
    persistRoot = "/persist";
    system = { enable = true; branch = "trunk"; };
    addedApps.permissions.secrets = "saved passwords";
    addedApps.sandbox = { id, presets, configDir, ... }: pkgs.writeShellScriptBin id "echo ${toString configDir} ${toString presets}";
  };
  inherit (nixpkgs) lib;
  inherit (system) config;
  etc = config.environment.etc;
  apps = config.system.build.addedApps;
  person = { users.users.alice = { isNormalUser = true; uid = 1000; }; };
  # As most people have it: Nixbox's own sandbox, and a home folder that stays.
  usual = (evaluateWith [ person ] { }).config;
  # With the history of what apps use.
  recorded = (evaluateWith [ person ] { activity = { enable = true; keepDays = 30; }; }).config;
  # With the home folder emptied at boot.
  emptied = (evaluateWith [ person impermanence.nixosModules.impermanence ] { impermanence.enable = true; }).config;
  kept = emptied.environment.persistence."/persist".users.alice;
  failures = settings: map (entry: entry.message) (builtins.filter (entry: !entry.assertion) (configure settings).assertions);
in
assert config.programs.nixbox.addedApps.dataDirectories
  == [ ".config/hello-tool" ".local/share/hello-tool" ".config/hello-window" ".local/share/hello-window" ];
assert apps.hello-source.src.url == "https://github.com/example/hello-source/archive/refs/tags/v1.0.tar.gz";
assert lib.hasSuffix "/${(lib.importJSON ./example/nixbox/versions.json).hello-commit.rev}.tar.gz" apps.hello-commit.src.url;
assert apps.hello-page.src.url == "https://example.org/files/hello-1.0.whl";
assert apps.hello-editor.src.url == "https://marketplace.visualstudio.com/_apis/public/gallery/publishers/example/vsextensions/hello/1.0/vspackage";
# The rest of the configuration gets the packages themselves.
assert builtins.attrNames system.pkgs.addedApps == [ "hello-changed" "hello-commit" "hello-editor" "hello-library" "hello-nixpkgs" "hello-page" "hello-plain" "hello-service" "hello-source" "hello-tool" "hello-window" ];
assert system.pkgs.addedApps.hello-window.pname == "hello-window";
# Without an app.json, a folder only holds a package; "install" can say the same of an app.
assert !(apps ? hello-library);
assert builtins.filter (lib.hasPrefix "hello-") (map lib.getName config.environment.systemPackages)
  == [ "hello-changed" "hello-plain" "hello-tool" "hello-window" ];
# From nixpkgs: no pin, the version of the package, and no release to look into.
assert system.pkgs.addedApps.hello-nixpkgs.outPath == system.pkgs.hello.outPath;
assert lib.elem "hello" (map lib.getName config.environment.systemPackages);
assert apps.hello-changed.version == system.pkgs.hello.version;
assert apps.hello-service.src.url == "https://downloads.claude.ai/claude-code-releases/1.0/linux-x64/claude.zst";
assert apps.hello-tool.src.url == "https://github.com/example/hello-tool/releases/download/v1.0/hello-tool.tar.gz";
assert apps.hello-plain.src.url == "https://registry.npmjs.org/hello-plain/-/hello-plain-1.0.tgz";
assert apps.hello-plain.package.picture.url == "https://raw.githubusercontent.com/example/hello-plain/v1.0/assets/hello.png";
assert failures { apps = [ claude ]; user = "alice"; } == [ ];
assert builtins.length (failures { user = "alice"; apps = [ (claude // { id = "unknown"; }) ]; }) == 1;
assert builtins.length (failures { user = "alice"; apps = [ claude claude ]; }) == 1;
# A windowed app runs without a sandbox only when its app.json says so.
assert (configure { }).system.build.addedApps.hello-plain.installed.pname == "hello-plain";
assert !(builtins.tryEval (configure { sandbox.enable = false; }).system.build.addedApps.hello-window.installed.drvPath).success;
# The own sandbox: joined by sandbox.nix, with what the computer has to provide.
assert usual.programs.nixbox.user == "alice" && usual.programs.nixbox.persistRoot == null;
assert usual.system.build.addedApps.hello-window.installed.presets == [ "wayland" "audio" "controller" ];
assert lib.hasInfix "sandbox-controller-node" usual.services.udev.extraRules;
assert !(usual.systemd.services ? sandbox-hidraw-devices);
# Nothing is recorded unless asked for, and then every sandboxed app is known by its scope.
assert !(usual.systemd.user.services ? nixbox-record) && (builtins.fromJSON usual.environment.etc."nixbox/config.json".text).activity == null;
assert lib.hasSuffix "/bin/nixbox-record" recorded.systemd.user.services.nixbox-record.serviceConfig.ExecStart;
# Nobody to give a controller to, and no impermanence module: said in words.
assert builtins.length (failures { }) == 1;
assert lib.any (lib.hasInfix "nix-community/impermanence") (failures { user = "alice"; impermanence.enable = true; });
assert emptied.programs.nixbox.persistRoot == "/persist";
assert lib.sort lib.lessThan (map (entry: entry.directory) kept.directories)
  == [ ".config/hello-tool" ".config/hello-window" ".local/share/hello-tool" ".local/share/hello-window" ".local/state/nixbox" ];
assert map (entry: entry.file) kept.files == [ ".hello-2" ];

pkgs.runCommand "nixbox-module-check" { nativeBuildInputs = [ pkgs.python3 pkgs.jq ]; } ''
  set -euo pipefail
  test "$(${apps.hello-window.installed}/bin/hello-window)" = "hello-window wayland audio"
  test "$(${apps.hello-changed.installed}/bin/hello-changed)" = "wayland secrets"
  test "${apps.hello-tool.installed.pname}" = hello-tool
  test "$(cat ${system.pkgs.addedApps.hello-library})" = "next to hello-tool"
  test "$(${apps.hello-plain.installed}/bin/hello)" = plain
  test -x ${usual.system.build.addedApps.hello-window.installed}/bin/hello
  test -x ${usual.system.build.addedApps.hello-window.installed}/bin/hello-window
  # The hidden trial leaves out what the user has not agreed to yet.
  grep -q hello-window ${apps.hello-window.trial}

  grep -q app-nixbox-hello-window- "$(readlink -f ${recorded.system.build.addedApps.hello-window.installed}/bin/hello-window)"
  ! grep -q app-nixbox- "$(readlink -f ${usual.system.build.addedApps.hello-window.installed}/bin/hello-window)"
  jq -e '.activity | .keepDays == 30 and .apps["hello-window"].name == "hello" and (.apps["hello-window"].package | startswith("/nix/store/"))
    and (.apps["hello-window"].data | index(".config/hello-window") != null) and (.apps | has("hello-tool"))' ${recorded.environment.etc."nixbox/config.json".source}

  cp ${etc."nixbox/installed.json".source} installed.json
  jq -e '. == {"claude": "2.0.0", "hello-changed": "${system.pkgs.hello.version}", "hello-nixpkgs": "${system.pkgs.hello.version}", "hello-commit": "0-unstable-2026-01-02.0304", "hello-editor": "1.0", "hello-page": "1.0", "hello-plain": "1.0",
    "hello-service": "1.0", "hello-source": "1.0", "hello-tool": "1.0", "hello-window": "1.0"}' installed.json
  export NIXBOX_CONFIG=${etc."nixbox/config.json".source} PYTHONPATH=${../.} PYTHONDONTWRITEBYTECODE=1
  python3 - <<'END'
  from pathlib import Path
  from nixbox import engine, github, sources
  from nixbox.settings import SETTINGS
  sources.register(Path("${./example}"))
  assert [app.id for app in sources.APPS] == ["claude", "hello-changed", "hello-commit", "hello-editor", "hello-nixpkgs", "hello-page", "hello-plain", "hello-service", "hello-source", "hello-tool", "hello-window"]
  for id, url in {"hello-source": "${apps.hello-source.src.url}", "hello-page": "${apps.hello-page.src.url}", "hello-editor": "${apps.hello-editor.src.url}"}.items():
      assert sources.find(id).url("1.0") == url, id
  assert sources.find("hi").url("1.0") == "${apps.hello-plain.src.url}"
  assert list(sources.CATEGORIES) == "${toString (import ./categories.nix)}".split()
  assert [sources.find(id).category for id in ("claude", "hello-tool", "hello-plain")] == ["AI", "Development", "Other"]
  assert sources.PIN_FILES == ("nixbox/versions.json",)
  assert engine.repo_path() == Path.home() / "nixos"
  assert 'nixosConfigurations."example"' in engine.SYSTEM_ATTR
  assert SETTINGS.permissions["secrets"] == "saved passwords" and "host-network" in SETTINGS.permissions and sources.find("hello-changed").unpinned
  assert SETTINGS.sandbox and SETTINGS.persistRoot == "/persist" and github.branch() == "trunk"
  END
  touch $out
''
