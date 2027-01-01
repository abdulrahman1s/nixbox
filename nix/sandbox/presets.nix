# Permission presets: named nixpak modules an app opts into.
#
# What each one really grants (read before adding one to an app):
#   network       - Internet and LAN through pasta, in the sandbox's own network
#                   namespace: the host's loopback services and its abstract
#                   sockets (Xwayland's included) stay out of reach. The host's
#                   ports bound to all interfaces still answer on its LAN
#                   address. No inbound connections, multicast or broadcast,
#                   so LAN discovery other than Avahi does not work. The
#                   sandbox is 192.168.1.100 behind gateway 192.168.1.1 (DNS
#                   to it reaches the host's resolver) — nixpak's fixed
#                   anti-fingerprinting addresses.
#   host-network  - The host network namespace: everything `network` reaches
#                   plus every service on localhost, abstract sockets (the
#                   X display without the x11 preset) and LAN discovery. Only
#                   for apps that must talk to a host service over loopback.
#   wayland       - A restricted compositor socket + GTK/GNOME theming, fonts,
#                   cursor. No screen capture, clipboard managers, virtual
#                   input or layer shell (see wayland-context.c, also for
#                   compositors that offer none of these to anybody).
#   x11           - The session's X display. X11 clients can read each other's
#                   input and windows; there is one X server for all of them.
#   gpu           - GPU device nodes + driver paths, and read-only /sys/devices
#                   (the whole device tree: hardware inventory, serials).
#   audio         - Playing sound, through a filtered Pulse socket: no recording,
#                   and nothing of what other applications play (sound.rs).
#   microphone    - The Pulse and PipeWire sockets themselves + raw ALSA and MIDI:
#                   recording, also of what other applications play, and every
#                   setting of the sound server. Includes `audio`.
#   controller    - Game controllers only (/dev/sandbox-input, see
#                   devices.nix).
#   usb           - Raw USB device access and enumeration.
#   webcam        - V4L2 video capture devices present at launch.
#   bluetooth     - BlueZ on the system bus, through a filtering proxy.
#   kvm           - /dev/kvm for hardware-accelerated virtualization.
#   u2f           - hidraw nodes of uaccess-tagged devices (security keys) +
#                   the pcscd socket for smart cards.
#   discovery     - Avahi/mDNS service discovery.
#   portals       - The desktop portal: file chooser, screen share, opening
#                   links and files. Each request is confirmed in a host dialog.
#   separate-user-portals - `portals` without file chooser or document mount, for
#                   an app with its own user (separate-user.nix); adds showing a
#                   file in the file manager.
#   notifications - Desktop notifications.
#   systray       - System tray icon (StatusNotifier).
#   secrets       - The Secret Service: the ENTIRE login keyring, not a
#                   per-app slice.
#   mpris         - Media player status/control export.
#   accounts      - /etc/passwd, /etc/group and nsswitch.conf: every account
#                   name on the host, for apps that look up the current user.
#
# Presets set environment variables with mkDefault: above the base
# passthrough, below an app's extraPerms. Two definitions of one variable at
# the same priority would not conflict, they would be concatenated (nixpak's
# value type has no merge function), so presets that overlap decide by `has`.
{ pkgs }:

{ name, appId, presets }:

let
  lib = pkgs.lib;

  has = preset: builtins.elem preset presets;
  presetEnv = lib.mapAttrs (_: lib.mkDefault);

  # libpulse rejects an empty PULSE_SERVER instead of discovering the default.
  # Point clients at the socket mounted by the preset.
  pulseServer = sloth: presetEnv {
    PULSE_SERVER = sloth.concat [ "unix:" sloth.runtimeDir "/pulse/native" ];
  };

  alsaThroughPulse = pkgs.writeText "asound.conf" ''
    pcm_type.pulse.lib "${pkgs.alsa-plugins}/lib/alsa-lib/libasound_module_pcm_pulse.so"
    ctl_type.pulse.lib "${pkgs.alsa-plugins}/lib/alsa-lib/libasound_module_ctl_pulse.so"
    pcm.!default { type pulse }
    ctl.!default { type pulse }
  '';

  # libudev reports no device that is plugged in later unless this exists: it takes udev for not
  # running. An empty file is enough, so udev's own socket stays outside. `usb` binds all of /run/udev.
  hotplug = [ "/run/udev/data" ]
    ++ lib.optional (!has "usb") [ "${pkgs.emptyFile}" "/run/udev/control" ];

  table = {
    # -- Sandbox capabilities --
    network = {
      bubblewrap.network = true;
      pasta.enable = true;
      # Otherwise pasta prints its interface setup on every launch.
      pasta.args = [ "--quiet" ];
    };

    host-network = {
      bubblewrap.network = true;
    };

    wayland =
      { sloth, ... }:
      {
        bubblewrap.env = presetEnv {
          # The session launcher creates this socket per launch.
          WAYLAND_DISPLAY = "wayland-0";
          NIXOS_OZONE_WL = "1"; # Chromium/Electron native Wayland
          XDG_SESSION_TYPE = "wayland";

          # Toolkit hints — prefer Wayland, fall back to X11/xcb if
          # the app can't talk Wayland. Without these, Qt apps stay
          # on xcb (blurry HiDPI, no fractional scaling) and
          # Firefox/Thunderbird default to X11 too.
          GDK_BACKEND = "wayland,x11";
          QT_QPA_PLATFORM = "wayland;xcb";
          MOZ_ENABLE_WAYLAND = "1";

          # Cursor — pass through host settings so sandboxed apps
          # pick up the correct cursor theme and size.
          # envOr: use host value if set, otherwise fall back to GNOME defaults.
          XCURSOR_THEME = sloth.envOr "XCURSOR_THEME" "default";
          XCURSOR_SIZE = sloth.envOr "XCURSOR_SIZE" "24";
        };

        bubblewrap.bind.ro = [
          [
            (sloth.env "SANDBOX_WAYLAND_SOCKET")
            (sloth.concat' sloth.runtimeDir "/wayland-0")
          ]
        ]
        ++ map (suffix: sloth.concat' sloth.homeDir suffix) [
          "/.config/dconf"
          "/.config/gtk-3.0"
          "/.config/gtk-4.0"
          "/.local/share/fonts"
          "/.config/fontconfig"
          "/.local/share/themes"
        ]
        ++ [
          # NixOS system profile theme/icon data.
          "/run/current-system/sw/share/themes"
          "/run/current-system/sw/share/icons"
          "/run/current-system/sw/share/glib-2.0"
        ];
      };

    x11 =
      { sloth, ... }:
      {
        bubblewrap.env = presetEnv ({
          DISPLAY = sloth.env "DISPLAY";
        } // lib.optionalAttrs (!has "wayland") {
          XDG_SESSION_TYPE = "x11";
        });

        # Only this display's socket, not the directory: any client could
        # otherwise leave sockets for displays that do not exist yet. A
        # device bind because those are applied after the private /tmp
        # mount; on a socket it behaves like a plain bind. The filesystem
        # socket is the only one an offline sandbox can reach — the abstract
        # one belongs to the host network namespace.
        bubblewrap.bind.dev = [
          (sloth.env "SANDBOX_X11_SOCKET")
        ];
      };

    controller = {
      # udev creates nodes here only for ID_INPUT_JOYSTICK devices.
      # Exposing /dev/input or uinput also permits keylogging/injection.
      bubblewrap.bind.dev = [ [ "/dev/sandbox-input" "/dev/input" ] ];
      bubblewrap.bind.ro = hotplug;
    };

    gpu = {
      bubblewrap.bind = {
        # NVIDIA nodes only exist when the proprietary driver is
        # loaded; nixpak tolerates missing sources at bind time
        # (silently skips, doesn't error), so listing them
        # unconditionally is portable across NVIDIA/non-NVIDIA hosts.
        dev = [
          "/dev/dri"
          "/dev/nvidia0"
          "/dev/nvidiactl"
          "/dev/nvidia-modeset"
          "/dev/nvidia-uvm"
          "/dev/nvidia-uvm-tools"
          # NVIDIA exposes restricted driver capabilities through this
          # directory. Omitting it can leave libmpv with working audio but
          # a black video surface; upstream Stremio fixed the same symptom
          # by widening its Flatpak to --device=all. Keep our preset narrow
          # while forwarding the missing NVIDIA capability nodes.
          "/dev/nvidia-caps"
        ];

        ro = [
          "/run/opengl-driver"
          "/run/opengl-driver-32"
          "/usr/share/drirc.d"

          # Only expose the /sys subtrees that GPU drivers actually read.
          # Mesa/libdrm needs: /sys/dev/char, /sys/class/drm, /sys/bus/pci
          # NVIDIA driver needs: /sys/bus/pci, /sys/devices (PCI tree walk)
          "/sys/bus/pci" # PCI bus enumeration for GPU detection
          "/sys/class/drm" # DRM device class
          "/sys/dev/char" # Device number → sysfs path mapping
          "/sys/devices" # Full device tree (needed for driver init)
          "/sys/class/hwmon" # NVIDIA driver looks for fan/temp sensors here, but it's not critical
        ];
      };
    };

    audio =
      { sloth, ... }:
      lib.mkIf (!has "microphone") {
        bubblewrap.env = pulseServer sloth;
        bubblewrap.bind.rw = [
          # The session launcher creates this socket per launch.
          [ (sloth.env "SANDBOX_SOUND_SOCKET") (sloth.concat' sloth.runtimeDir "/pulse/native") ]
        ];
        # ALSA has no playback-only device: the one that sets the volume also
        # opens the microphone's. Programs that know only ALSA get Pulse.
        bubblewrap.bind.ro = [ [ "${alsaThroughPulse}" "/etc/asound.conf" ] ];
      };

    microphone =
      { sloth, ... }:
      {
        bubblewrap.sockets.pulse = true;
        bubblewrap.env = pulseServer sloth;
        bubblewrap.bind.rw = [
          (sloth.concat' sloth.runtimeDir "/pipewire-0")
        ];
        # Bind the whole /dev/snd, not just seq. Apps that bypass
        # PipeWire and open raw ALSA (/dev/snd/pcm*, controlC*) —
        # many games and older audio tools — need the device nodes
        # directly. seq alone covered MIDI but not playback.
        bubblewrap.bind.dev = [
          "/dev/snd"
        ];
      };

    usb = {
      bubblewrap.bind = {
        dev = [
          "/dev/bus/usb" # Actual USB device access (read/write/ioctl)
        ];
        ro = [
          "/sys/bus/usb"
          "/sys/dev"
          "/run/udev"
        ];
      };
    };

    discovery = {
      bubblewrap.bind.rw = [
        "/run/avahi-daemon/socket"
      ];
    };

    # -- D-Bus service access --
    portals =
      { sloth, ... }:
      {
        dbus.policies = {
          "org.freedesktop.DBus" = "talk";
          "org.freedesktop.portal.Desktop" = "talk";
          "org.freedesktop.portal.Documents" = "talk";
        };

        # The document portal's FUSE mount, where files picked in a portal
        # dialog or pasted from the clipboard appear. Only this app's
        # subtree: the root lists the documents of every application. The
        # session launcher starts the portal first, so the source exists.
        bubblewrap.bind.rw = lib.mkAfter [
          [
            (sloth.concat' sloth.runtimeDir "/doc/by-app/${appId}")
            (sloth.concat' sloth.runtimeDir "/doc")
          ]
        ];
      };

    # `portals` for an app that runs as its own user (separate-user.nix). The
    # document portal cannot serve it, so the file chooser must stay the
    # toolkit's own, which shows exactly the shared folders. Without
    # org.freedesktop.DBus.Properties the portal's version cannot be read, and
    # Chromium then uses that dialog and FileManager1.
    separate-user-portals = {
      dbus.rules.call = {
        "org.freedesktop.portal.Desktop" = [
          "org.freedesktop.portal.Settings.*@/org/freedesktop/portal/desktop"
          "org.freedesktop.portal.OpenURI.*@/org/freedesktop/portal/desktop"
          "org.freedesktop.portal.ScreenCast.*@/org/freedesktop/portal/desktop"
          "org.freedesktop.portal.Camera.*@/org/freedesktop/portal/desktop"
          "org.freedesktop.portal.Inhibit.*@/org/freedesktop/portal/desktop"
          "org.freedesktop.portal.Request.*"
          "org.freedesktop.portal.Session.*"
        ];
        # Files pasted or dropped from a file manager.
        "org.freedesktop.portal.Documents" = [
          "org.freedesktop.portal.FileTransfer.*@/org/freedesktop/portal/documents"
        ];
        "org.freedesktop.FileManager1" = [
          "org.freedesktop.FileManager1.*@/org/freedesktop/FileManager1"
        ];
      };
      dbus.rules.broadcast."org.freedesktop.portal.Desktop" = [
        "org.freedesktop.portal.Settings.*@/org/freedesktop/portal/desktop"
      ];
    };

    notifications = {
      dbus.policies = {
        "org.freedesktop.Notifications" = "talk";
      };
    };

    systray = {
      dbus.policies = {
        "org.kde.StatusNotifierWatcher" = "talk";
      };
    };

    secrets = {
      dbus.policies = {
        "org.freedesktop.secrets" = "talk"; # System keyring integration
      };
    };

    mpris = {
      dbus.policies = {
        "org.mpris.MediaPlayer2.*" = "own";
      };
    };

    accounts = {
      bubblewrap.bind.ro = [
        "/etc/passwd"
        "/etc/group"
        "/etc/nsswitch.conf"
      ];
    };

    # V4L2 video capture: /dev/video<0..9> device nodes + sysfs
    # class for enumeration. Listed unconditionally — nixpak skips
    # missing sources, and hotplug works as long as the device is
    # present before the app launches (bind mounts can't be added
    # to a running namespace).
    webcam = {
      bubblewrap.bind = {
        dev = map (i: "/dev/video" + toString i) (lib.range 0 9);
        ro = [
          "/sys/class/video4linux"
        ];
      };
    };

    # BlueZ D-Bus surface. Pair with the `audio` preset for A2DP
    # playback — PipeWire bridges Bluetooth audio, so no extra device binds
    # are needed.
    bluetooth =
      { sloth, ... }:
      {
        # BlueZ lives on the system bus, not the session bus. The raw socket
        # stays outside the mount namespace — a read-only bind of a Unix
        # socket still permits arbitrary calls through it. The session
        # launcher supplies a filtered one instead (`systemBusTalk` below).
        bubblewrap.bind.rw = [
          [ (sloth.env "SANDBOX_SYSTEM_BUS_SOCKET") "/run/dbus/system_bus_socket" ]
        ];
        bubblewrap.env = presetEnv {
          DBUS_SYSTEM_BUS_ADDRESS = "unix:path=/run/dbus/system_bus_socket";
        };
      };

    # /dev/kvm for hardware-accelerated virtualization (QEMU,
    # Crosvm, etc.). User must already be in the `kvm` group on
    # the host — this preset only forwards the device node.
    kvm = {
      bubblewrap.bind.dev = [
        "/dev/kvm"
      ];
    };

    # Security keys: U2F/FIDO2 via /dev/hidraw<0..20> (browsers,
    # libfido2) and smart card / OpenPGP card mode via pcscd's
    # Unix socket. Stable proxy nodes let devices appear and disappear
    # after the sandbox starts; each node retains its kernel major/minor
    # and is opened to the user only while its device is uaccess-tagged.
    u2f = {
      bubblewrap.bind = {
        dev = map
          (i: [
            "/dev/hidraw-proxy/hidraw${toString i}"
            "/dev/hidraw${toString i}"
          ])
          (lib.range 0 20);
        ro = [
          "/sys/class/hidraw"
          "/sys/bus/hid"
          # libudev walks /sys/devices to enumerate HID nodes;
          # without it, udev_enumerate_* returns nothing and most
          # FIDO libraries silently fail to find the key.
          "/sys/devices"
        ] ++ hotplug;
        rw = [
          "/run/pcscd"
        ];
      };
    };
  };

  unknown = lib.filter (preset: !(table ? ${preset})) presets;
in
if unknown != [ ] then
  throw "mkSandboxed (${name}): unknown preset(s) ${lib.concatStringsSep ", " unknown}. Available presets: ${lib.concatStringsSep ", " (builtins.attrNames table)}"
else if has "network" && has "host-network" then
  # pasta would win silently and break whatever needed the host namespace.
  throw "mkSandboxed (${name}): use either \"network\" or \"host-network\", not both"
else {
  modules = map (preset: table.${preset}) (lib.unique presets);

  # What the session launcher must set up outside the sandbox.
  launcher = {
    wayland = has "wayland";
    x11 = has "x11";
    sound = has "audio" && !has "microphone";
    portals = has "portals";
    systemBusTalk = lib.optionals (has "bluetooth") [ "org.bluez" ];
  };
}
