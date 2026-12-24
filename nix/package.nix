{ lib, python3Packages, wrapGAppsHook4, gobject-introspection, libadwaita, adwaita-icon-theme
, makeDesktopItem, copyDesktopItems, git, nix, nvd, zsh, jq, btrfs-progs, kmod }:

python3Packages.buildPythonApplication {
  pname = "nixbox";
  version = (lib.importTOML ../pyproject.toml).project.version;
  pyproject = true;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [ ../nixbox ../tests ../pyproject.toml ];
  };

  build-system = [ python3Packages.setuptools ];
  dependencies = [ python3Packages.pygobject3 python3Packages.brotli ];
  nativeBuildInputs = [ wrapGAppsHook4 gobject-introspection copyDesktopItems ];
  buildInputs = [ libadwaita adwaita-icon-theme ];

  # Adwaita's icons under names of our own, so that they look the same in every theme.
  postInstall = ''
    icons=$out/share/icons/hicolor/symbolic/apps
    mkdir -p $icons
    for name in $(grep -oh '"nixbox-[a-z-]*-symbolic"' nixbox/*.py | tr -d '"' | sort -u); do
      cp "$(find ${adwaita-icon-theme}/share/icons/Adwaita/symbolic -name "''${name#nixbox-}.svg" | grep .)" $icons/$name.svg
    done
  '';

  desktopItems = [
    (makeDesktopItem {
      name = "io.github.abdulrahman1s.Nixbox";
      desktopName = "Nixbox";
      comment = "Find, install and update apps, and decide what they may use";
      exec = "nixbox";
      icon = "system-software-install";
      categories = [ "System" "PackageManager" ];
      keywords = [ "store" "install" "apps" "permissions" "upgrade" "updates" "security" "size" "clean" ];
      startupWMClass = "io.github.abdulrahman1s.Nixbox";
    })
  ];

  # sudo and pkexec come from the system: only its wrappers are setuid.
  dontWrapGApps = true;
  preFixup = ''
    makeWrapperArgs+=("''${gappsWrapperArgs[@]}" --suffix PATH : ${lib.makeBinPath [ git nix nvd zsh jq btrfs-progs kmod ]})
  '';

  nativeCheckInputs = [ python3Packages.unittestCheckHook nix git zsh jq ];
  unittestFlags = [ "-s" "tests" "-t" "." ];

  meta = {
    description = "An app store for your NixOS configuration, with permissions";
    homepage = "https://github.com/abdulrahman1s/nixbox";
    license = lib.licenses.mit;
    mainProgram = "nixbox";
    platforms = [ "x86_64-linux" ];
  };
}
