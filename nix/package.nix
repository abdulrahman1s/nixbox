{ lib, rustPlatform, pkg-config, wrapGAppsHook4, libadwaita, adwaita-icon-theme, sqlite, xz, zstd
, makeDesktopItem, copyDesktopItems, git, nix, nvd, zsh, jq, btrfs-progs, kmod
, swayidle, pipewire, systemd, file, unzip }:

let crate = import ./crate.nix { inherit lib; };
in
rustPlatform.buildRustPackage (crate // {
  pname = "nixbox";

  nativeBuildInputs = [ pkg-config wrapGAppsHook4 copyDesktopItems ];
  buildInputs = [ libadwaita sqlite xz zstd ];
  cargoBuildFlags = map (name: "--bin=${name}") [ "nixbox" "nixbox-record" "nixbox-inspect" "nixbox-try" ];

  nativeCheckInputs = [ nix git zsh jq file unzip zstd ];
  preCheck = "export HOME=$(mktemp -d)";

  # The programs that only nix/added-apps.nix runs stay off the PATH. The icons
  # are Adwaita's under names of our own, so that they look the same in every theme.
  postInstall = ''
    mkdir -p $out/libexec
    mv $out/bin/nixbox-{inspect,try} $out/libexec/

    icons=$out/share/icons/hicolor/symbolic/apps
    mkdir -p $icons
    for name in $(grep -rohE '"nixbox-[a-z-]*-symbolic"' src | tr -d '"' | sort -u); do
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

  # Only the window needs GTK's surroundings. sudo and pkexec come from the
  # system: only its wrappers are setuid.
  dontWrapGApps = true;
  postFixup = ''
    wrapProgram $out/bin/nixbox "''${gappsWrapperArgs[@]}" \
      --suffix PATH : ${lib.makeBinPath [ git nix nvd zsh jq btrfs-progs kmod ]}
    # As a service it finds nothing else of the system.
    wrapProgram $out/bin/nixbox-record --prefix PATH : ${lib.makeBinPath [ swayidle pipewire nix systemd ]}
  '';

  meta = crate.meta // { mainProgram = "nixbox"; };
})
