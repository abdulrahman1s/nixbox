# Device nodes for the `controller` and `u2f` presets, which the kernel's own
# would give away too much: /dev/input holds every keyboard, and a hidraw node
# that appears later never reaches a sandbox that is already running.
{ lib, pkgs, user, controllers, securityKeys }:

let
  inherit (pkgs) coreutils systemd;

  controllerNode = pkgs.writeShellScript "sandbox-controller-node" ''
    set -eu
    action=$1 major=$2 minor=$3 device=$4
    case "$major:$minor" in *[!0-9:]*|:*|*:) exit 1 ;; esac
    case "$device" in event[0-9]*) ;; *) exit 1 ;; esac
    node="/dev/sandbox-input/$device"
    case "$action" in
      add)
        ${coreutils}/bin/install -d -m 0755 -o root -g root /dev/sandbox-input
        if [ ! -e "$node" ]; then
          ${coreutils}/bin/mknod "$node" c "$major" "$minor"
        fi
        ${coreutils}/bin/chown ${user}:users "$node"
        ${coreutils}/bin/chmod 0600 "$node"
        ;;
      remove) ${coreutils}/bin/rm -f -- "$node" ;;
    esac
  '';

  # Sandboxes with the u2f preset bind /dev/hidraw-proxy/hidraw<n> for every
  # minor, so a key plugged in later is reachable. Such a node bypasses the
  # real node's permissions; it is opened to the user only while udev tags
  # the device behind it `uaccess` (security keys, plus anything given an
  # explicit rule), and to the group of apps that run as their own user
  # (separate-user.nix). A keyboard's or mouse's raw HID interface stays closed.
  hidrawAccess = pkgs.writeShellScript "sandbox-hidraw-access" ''
    set -eu
    minor=$1 action=''${2:-sync}
    case "$minor" in "" | *[!0-9]*) exit 1 ;; esac
    node="/dev/hidraw-proxy/hidraw$minor"
    [ -e "$node" ] || exit 0
    owner=root group=root mode=0600
    if [ "$action" != revoke ]; then
      # udev passes the tags set by all rules, whatever their file order;
      # its database, already written at this point, has the same.
      tags=''${CURRENT_TAGS-$(${systemd}/bin/udevadm info --query=property \
        --property=CURRENT_TAGS --value "/dev/hidraw$minor" 2>/dev/null || true)}
      case "$tags" in
        *:uaccess:*) owner=${user} group=sandbox-security-keys mode=0660 ;;
      esac
    fi
    ${coreutils}/bin/chown "$owner:$group" "$node"
    ${coreutils}/bin/chmod "$mode" "$node"
  '';
in
lib.mkMerge [
  (lib.mkIf controllers {
    # A separate device tree allows controller hotplug without exposing keyboards.
    systemd.tmpfiles.rules = [ "d /dev/sandbox-input 0755 root root -" ];
    # A device that is also a keyboard is never shared, whatever else it claims.
    services.udev.extraRules = ''
      ACTION=="add|remove", SUBSYSTEM=="input", KERNEL=="event*", ENV{ID_INPUT_JOYSTICK}=="1", ENV{ID_INPUT_KEYBOARD}!="1", RUN+="${controllerNode} $env{ACTION} %M %m %k"
    '';
  })
  (lib.mkIf securityKeys {
    users.groups.sandbox-security-keys = { };
    services.udev.extraRules = ''
      ACTION!="remove", SUBSYSTEM=="hidraw", RUN+="${hidrawAccess} %m"
      ACTION=="remove", SUBSYSTEM=="hidraw", RUN+="${hidrawAccess} %m revoke"
    '';
    systemd.services.sandbox-hidraw-devices = {
      description = "Create stable hidraw nodes for sandbox hotplug";
      wantedBy = [ "multi-user.target" ];
      before = [ "display-manager.service" ];
      after = [ "systemd-modules-load.service" "systemd-udevd.service" ];
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
      };
      script = ''
        major=$(${pkgs.gawk}/bin/awk '$2 == "hidraw" { print $1; exit }' /proc/devices)
        if [ -z "$major" ]; then
          ${pkgs.kmod}/bin/modprobe hidraw || true
          major=$(${pkgs.gawk}/bin/awk '$2 == "hidraw" { print $1; exit }' /proc/devices)
        fi

        if [ -z "$major" ]; then
          echo "hidraw character-device major is unavailable" >&2
          exit 1
        fi

        ${coreutils}/bin/install -d -m 0755 /dev/hidraw-proxy
        for minor in $(${coreutils}/bin/seq 0 20); do
          node="/dev/hidraw-proxy/hidraw$minor"
          if [ ! -e "$node" ]; then
            ${coreutils}/bin/mknod -m 0600 "$node" c "$major" "$minor"
          fi
          ${coreutils}/bin/chown root:root "$node"
          ${coreutils}/bin/chmod 0600 "$node"
        done

        # Devices present before the nodes existed got no grant from the udev
        # rule; replay their events.
        ${systemd}/bin/udevadm trigger --action=add --subsystem-match=hidraw
      '';
    };
  })
]
