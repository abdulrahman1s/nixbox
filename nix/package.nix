{ lib, python3Packages, wrapGAppsHook4, gobject-introspection, libadwaita, adwaita-icon-theme
, makeDesktopItem, copyDesktopItems, git, nix, nvd, zsh, jq, btrfs-progs, kmod }:

python3Packages.buildPythonApplication {
  pname = "app-updates";
  version = (lib.importTOML ../pyproject.toml).project.version;
  pyproject = true;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [ ../app_updates ../tests ../pyproject.toml ];
  };

  build-system = [ python3Packages.setuptools ];
  dependencies = [ python3Packages.pygobject3 ];
  nativeBuildInputs = [ wrapGAppsHook4 gobject-introspection copyDesktopItems ];
  buildInputs = [ libadwaita adwaita-icon-theme ];

  desktopItems = [
    (makeDesktopItem {
      name = "io.github.abdulrahman1s.AppUpdates";
      desktopName = "App Updates";
      comment = "Update apps and the system, check security and free disk space";
      exec = "app-updates";
      icon = "system-software-update";
      categories = [ "System" "PackageManager" ];
      keywords = [ "upgrade" "version" "release" "security" "size" "clean" ];
      startupWMClass = "io.github.abdulrahman1s.AppUpdates";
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
    description = "Update the apps and the system of a NixOS flake";
    homepage = "https://github.com/abdulrahman1s/app-updates";
    license = lib.licenses.mit;
    mainProgram = "app-updates";
    platforms = [ "x86_64-linux" ];
  };
}
