# Base sandbox: the nixpak module every sandboxed app gets.
#
#   - Private /tmp (tmpfs), new session (TIOCSTI), die-with-parent
#   - Offline unless the `network` or `host-network` preset says otherwise
#   - Cleared environment; only the allowlist below is forwarded
#   - Dummy machine-id (anti-fingerprinting)
#   - Read-only: fonts, complete system trust store, time zone and locale
#                data, os-release, resolv.conf and hosts (except under pasta), ~/.icons
#   - Read-write: the app's own config directory and declared home binds
{ pkgs, sandboxedXdgUtils }:

let
  lib = pkgs.lib;

  # Anti-fingerprinting: all sandboxed apps see a zeroed machine-id
  dummyMachineId = pkgs.writeText "machine-id" "00000000000000000000000000000000\n";

  # NixOS' compatibility names in /etc/ssl/certs are absolute symlinks into
  # /etc/static/ssl/certs. Bind both directories: exposing only the first one
  # leaves GLib/GnuTLS with zero trusted certificates after it follows the
  # symlink, while binding all of /etc/static would disclose unrelated system
  # configuration. Keeping this in the base sandbox also preserves custom CAs
  # added through security.pki for every current and future sandboxed app.
  systemTrustPaths = [
    "/etc/ssl/certs"
    "/etc/static/ssl/certs"
  ];

  # Host variables forwarded into every sandbox when they are set. Shells
  # export API credentials; a filesystem sandbox does not prevent
  # applications from reading inherited environment data, so everything else
  # is dropped. Apps add their own through `envPassthrough`.
  passthrough = [
    "HOME" "USER" "LOGNAME" "TERM" "TZ" "TZDIR" "LD_LIBRARY_PATH"
    # Without the archive every LANG below falls back to the C locale.
    "LOCALE_ARCHIVE"
    "LANG" "LANGUAGE" "LC_ALL" "LC_CTYPE" "LC_COLLATE"
    "LC_MESSAGES" "LC_MONETARY" "LC_NUMERIC" "LC_TIME"
    "XDG_RUNTIME_DIR" "XDG_CURRENT_DESKTOP" "XDG_SESSION_DESKTOP" "XDG_SESSION_TYPE"
    "DESKTOP_SESSION" "XDG_CONFIG_HOME" "XDG_CACHE_HOME"
    "XDG_DATA_HOME" "XDG_STATE_HOME" "XDG_CONFIG_DIRS" "XDG_DATA_DIRS"
    # A launcher hands these over so the new window may take focus.
    "XDG_ACTIVATION_TOKEN" "DESKTOP_STARTUP_ID"
    "DISPLAY" "XAUTHORITY"
    "XCURSOR_THEME" "XCURSOR_SIZE" "XCURSOR_PATH" "GTK_THEME" "GTK_USE_PORTAL"
    "NO_AT_BRIDGE"
    "GTK_PATH" "GTK_A11Y" "GDK_PIXBUF_MODULE_FILE" "GIO_EXTRA_MODULES"
    "GST_PLUGIN_SYSTEM_PATH_1_0" "SDL_VIDEODRIVER"
    "QT_STYLE_OVERRIDE" "QT_QPA_PLATFORMTHEME"
    "SSL_CERT_FILE" "NIX_SSL_CERT_FILE"
    # GPU driver selection.
    "LIBGL_DRIVERS_PATH" "LIBVA_DRIVER_NAME" "VDPAU_DRIVER" "GBM_BACKEND"
    "VK_DRIVER_FILES" "VK_ICD_FILENAMES" "VK_LAYER_PATH" "VK_ADD_LAYER_PATH"
    "__GLX_VENDOR_LIBRARY_NAME" "__EGL_VENDOR_LIBRARY_FILENAMES"
    "__NV_PRIME_RENDER_OFFLOAD" "__VK_LAYER_NV_optimus"
  ];

  mkBase =
    { appId
    , entry # package holding the in-sandbox entry shim
    , entryBinPath
    , configDir
    , homeBinds
    , homeFiles # read-write; launcher.nix creates them
    , extraPackages
    , passthroughKeys
    }:
    { config, sloth, ... }:
    let
      home = suffix: sloth.concat' sloth.homeDir suffix;
    in
    {
      app.package = entry;
      app.binPath = entryBinPath;
      flatpak.appId = appId;

      dbus.policies = {
        "${appId}" = "own";
        "${appId}.*" = "own";
      };

      # An app that can reach the network may also hand a link or a visible
      # local path to the host. For an offline app this would be the one
      # way out — a URL carries data, and it starts a host handler — so it
      # needs the portals preset, where the choice is explicit.
      dbus.rules.call."org.freedesktop.portal.Desktop" = lib.mkIf config.bubblewrap.network [
        "org.freedesktop.DBus.Introspectable.Introspect@/org/freedesktop/portal/desktop"
        "org.freedesktop.portal.OpenURI.*@/org/freedesktop/portal/desktop"
      ];

      # --- SANDBOX HARDENING ---
      bubblewrap.newSession = true; # Prevent TIOCSTI terminal injection
      bubblewrap.dieWithParent = true; # Kill sandbox when parent exits
      bubblewrap.tmpfs = [ "/tmp" ]; # Private /tmp per sandbox

      # Offline by default. nixpak's own default is `true`, so without
      # this an app that omits the "network" preset silently keeps
      # host network. Use mkDefault so the "network" preset (which
      # sets bubblewrap.network = true) can override.
      bubblewrap.network = lib.mkDefault false;

      # nixpak cannot leave a variable out at launch time, so an unset host
      # variable arrives as "" and the entry shim removes it again. Lowest
      # priority: presets (mkDefault) and apps override these.
      bubblewrap.clearEnv = true;
      bubblewrap.env =
        lib.genAttrs passthroughKeys (key: lib.mkOptionDefault (sloth.envOr key ""))
        // lib.mapAttrs (_: lib.mkOptionDefault) {
          # Fixed, so a launch behaves the same from a terminal, a launcher
          # or a unit; the host's entries do not exist in here anyway.
          PATH = lib.makeBinPath ([ sandboxedXdgUtils ] ++ extraPackages);
          # Also covers xdg-open inside nested AppImage/FHS wrappers,
          # which prepend their own /usr/bin ahead of our helper.
          NIXOS_XDG_OPEN_USE_PORTAL = "1";
          SSL_CERT_FILE = sloth.envOr "SSL_CERT_FILE" "/etc/ssl/certs/ca-certificates.crt";
          NIX_SSL_CERT_FILE = sloth.envOr "NIX_SSL_CERT_FILE" "/etc/ssl/certs/ca-certificates.crt";
          TZDIR = sloth.envOr "TZDIR" "/etc/zoneinfo";
        };

      bubblewrap.bind.ro = [
        [ "${dummyMachineId}" "/etc/machine-id" ] # Dummy (anti-fingerprint)
        "/etc/os-release"
        # The bind turns the symlink into a plain file, which hides the zone
        # name; the session launcher exports it as TZ, resolved through the
        # zone database below.
        "/etc/localtime"
        "/etc/zoneinfo"
        # Where NixOS points LOCALE_ARCHIVE.
        "/run/current-system/sw/lib/locale"
        "/etc/fonts"
      ]
      # pasta mounts its own: the host's resolver is 127.0.0.53, which is the
      # sandbox's own loopback there.
      ++ lib.optionals (!(config.bubblewrap.network && config.pasta.enable)) [
        "/etc/resolv.conf" # DNS resolution
        "/etc/hosts" # Hostname resolution
      ]
      ++ systemTrustPaths
      ++ [ (home "/.icons") ]
      ++ map home homeBinds.ro;

      # Created before binding: a missing source is skipped silently, and
      # the app would then keep its profile on the sandbox's tmpfs and lose
      # it on exit.
      bubblewrap.bind.rw =
        map (suffix: sloth.mkdir (home suffix))
          (lib.unique (lib.optional (configDir != null) "/.config/${configDir}" ++ homeBinds.rw))
        ++ map home homeFiles;
    };
in
{
  inherit mkBase passthrough systemTrustPaths;
}
