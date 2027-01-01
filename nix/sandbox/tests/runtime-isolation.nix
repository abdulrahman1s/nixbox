# Isolation guarantees of the shared sandbox.
#
# The build checks the generated bubblewrap and D-Bus proxy arguments. The
# probes in the output check the same from inside a running sandbox, which a
# Nix build cannot do (no user namespaces, no session):
#
#   result/bin/sandbox-isolation-probe --utc-offset="$(date +%z)"
#   result/bin/sandbox-bluetooth-probe --bluetooth
#   result/bin/sandbox-network-probe   (needs internet)
{ pkgs, nixpak }:
let
  helpers = import ../. { inherit pkgs nixpak; };
  probe = pkgs.writeShellScriptBin "sandbox-isolation-probe" ''
    exec ${pkgs.python3}/bin/python3 - "$@" <<'PY'
    import locale
    import os
    from pathlib import Path
    import socket
    import ssl
    import struct
    import subprocess
    import sys
    import time

    assert 'SANDBOX_AUDIT_TOKEN' not in os.environ, 'Inherited shell secret exposed'
    runtime = Path(os.environ['XDG_RUNTIME_DIR'])
    for path in [runtime / 'bus', runtime / 'systemd/private', runtime / 'security-audit-sentinel']:
        assert not path.exists(), f'Host runtime path exposed: {path}'
    assert not (Path.home() / '.ssh').exists(), 'Home directory is exposed'
    proxy = runtime / 'nixpak-bus'
    assert proxy.is_socket(), 'Filtered session bus is unavailable'
    assert os.environ.get('HOME') and os.environ.get('PATH'), 'Application environment is incomplete'
    assert ssl.create_default_context().get_ca_certs(), 'TLS trust store is unavailable'

    # A variable the host did not set must be absent, not empty: an empty TZ
    # selects UTC, an empty driver override disables the default driver.
    empty = sorted(key for key, value in os.environ.items() if not value)
    assert not empty, f'Unset host variables arrived empty: {empty}'
    assert not [key for key in os.environ if key.startswith('SANDBOX_')], 'Launcher variables leaked'
    assert Path('/etc/zoneinfo/UTC').exists(), 'Time zone database is unavailable'
    # Raises when LANG names a locale the sandbox cannot load.
    locale.setlocale(locale.LC_ALL, "")
    for argument in sys.argv[1:]:
        if argument.startswith('--utc-offset='):
            expected = argument.split('=', 1)[1]
            assert time.strftime('%z') == expected, f'Local time is {time.strftime("%z")}, host has {expected}'

    def wayland_globals():
        connection = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        connection.settimeout(5)
        connection.connect(str(runtime / os.environ['WAYLAND_DISPLAY']))
        # wl_display.get_registry(2), then wl_display.sync(3).
        connection.sendall(struct.pack('<IHHI', 1, 1, 12, 2) + struct.pack('<IHHI', 1, 0, 12, 3))
        names, data = [], bytes()
        while True:
            chunk = connection.recv(65536)
            assert chunk, 'Compositor closed the connection'
            data += chunk
            while len(data) >= 8:
                sender, opcode, size = struct.unpack('<IHH', data[:8])
                if len(data) < size:
                    break
                body, data = data[8:size], data[size:]
                if sender == 3:
                    return names
                if sender == 2 and opcode == 0:
                    length = struct.unpack('<I', body[4:8])[0]
                    names.append(body[8:8 + length - 1].decode())

    if '--bluetooth' in sys.argv:
        assert 'WAYLAND_DISPLAY' not in os.environ, 'Display variable without the preset'
        system_bus = Path('/run/dbus/system_bus_socket')
        assert system_bus.is_socket(), 'Filtered system bus is unavailable'
        command = ['${pkgs.systemd}/bin/busctl', '--address=unix:path=' + str(system_bus)]
        forbidden = subprocess.run(command + ['get-property', 'org.freedesktop.systemd1',
            '/org/freedesktop/systemd1', 'org.freedesktop.systemd1.Manager', 'Version'], capture_output=True)
        assert forbidden.returncode != 0, 'System service manager exposed through BlueZ proxy'
        bluez = subprocess.run(command + ['call', 'org.bluez', '/', 'org.freedesktop.DBus.Peer', 'Ping'], capture_output=True)
        assert bluez.returncode == 0, 'BlueZ is unavailable through its proxy'
    else:
        # A game has to notice a controller that is connected while it runs.
        monitor = subprocess.run(['${pkgs.coreutils}/bin/timeout', '1', '${pkgs.systemd}/bin/udevadm', 'monitor', '--udev'],
            env={**os.environ, 'SYSTEMD_LOG_LEVEL': 'debug'}, capture_output=True, text=True)
        assert 'UDEV - the event' in monitor.stdout, f'udevadm monitor failed: {monitor.stderr}'
        assert 'not to be active' not in monitor.stderr, 'Devices plugged in later are not reported'
        assert not Path('/run/dbus/system_bus_socket').exists(), 'Raw system bus exposed'

        # The compositor must treat this client as sandboxed.
        names = wayland_globals()
        assert 'wl_compositor' in names and 'xdg_wm_base' in names, 'Compositor is unusable'
        privileged = ('security_context', 'virtual_keyboard', 'virtual_pointer', 'screencopy',
            'image_copy_capture', 'data_control', 'layer_shell', 'foreign_toplevel',
            'session_lock', 'input_method', 'output_management', 'gamma_control')
        exposed = sorted(name for name in names if any(word in name for word in privileged))
        assert not exposed, f'Privileged Wayland protocols are exposed: {exposed}'

        # Only this application's documents, not the portal's whole tree.
        documents = runtime / 'doc'
        # A plain directory would be the sandbox's tmpfs, losing saved files.
        assert documents.is_mount(), 'Document portal is not mounted'
        assert not (documents / 'by-app').exists(), 'Documents of other applications are exposed'

        # A mounted socket is insufficient if the environment makes libpulse
        # reject the server address before it attempts to connect.
        pulse = subprocess.run(['${pkgs.pulseaudio}/bin/pactl', 'info'],
            capture_output=True, text=True, timeout=10)
        assert pulse.returncode == 0, 'PulseAudio connection failed: ' + pulse.stderr
        sources = subprocess.run(['${pkgs.pulseaudio}/bin/pactl', 'list', 'short', 'sources'],
            capture_output=True, text=True, timeout=10)
        assert sources.returncode == 0 and not sources.stdout, 'Microphones are exposed without the preset'
        recording = subprocess.run(['${pkgs.pulseaudio}/bin/parec', '--raw'],
            capture_output=True, text=True, timeout=10)
        assert 'Access denied' in recording.stderr, 'Recording is allowed: ' + recording.stderr
        assert not (runtime / 'pipewire-0').exists() and not Path('/dev/snd').exists(), 'Raw sound devices are exposed'
        command = ['${pkgs.systemd}/bin/busctl', '--address=unix:path=' + str(proxy)]
        portal = subprocess.run(command + ['get-property', 'org.freedesktop.portal.Desktop',
            '/org/freedesktop/portal/desktop', 'org.freedesktop.portal.Settings', 'version'], capture_output=True)
        assert portal.returncode == 0, 'Desktop portal is unavailable'
        gvfs = subprocess.run(command + ['call', 'org.gtk.vfs.Daemon',
            '/org/gtk/vfs/Daemon', 'org.freedesktop.DBus.Peer', 'Ping'], capture_output=True)
        assert gvfs.returncode != 0, 'Host GVFS daemon is exposed'
    print('Runtime isolation probe passed')
    PY
  '';
  # Runs inside a `network` (pasta) sandbox. The host side below hands it a
  # loopback port and an abstract socket that it must not reach.
  networkInner = pkgs.writeShellScriptBin "sandbox-network-probe-inner" ''
    exec ${pkgs.python3}/bin/python3 - "$@" <<'PY'
    import socket
    import ssl
    import sys

    options = dict(argument.split('=', 1) for argument in sys.argv[1:])

    def refused(family, address):
        connection = socket.socket(family, socket.SOCK_STREAM)
        connection.settimeout(3)
        try:
            connection.connect(address)
        except OSError:
            return True
        finally:
            connection.close()
        return False

    assert refused(socket.AF_INET, ('127.0.0.1', int(options['--loopback-port']))), \
        'Host loopback service is reachable'
    assert refused(socket.AF_UNIX, '\0' + options['--abstract']), \
        'Host abstract socket is reachable'
    assert open('/etc/resolv.conf').read().split()[1] != '127.0.0.53', \
        'The host resolver address is unreachable under pasta'
    socket.getaddrinfo('nixos.org', 443)
    with socket.create_connection(('nixos.org', 443), timeout=10) as raw:
        with ssl.create_default_context().wrap_socket(raw, server_hostname='nixos.org'):
            pass
    print('Network isolation probe passed')
    PY
  '';
  networkSandbox = helpers.mkSandboxed {
    package = networkInner;
    name = "sandbox-network-probe-inner";
    configDir = null;
    exportDesktopFiles = false;
    presets = [ "network" ];
  };
  networkProbe = pkgs.writeShellScriptBin "sandbox-network-probe" ''
    exec ${pkgs.python3}/bin/python3 - ${networkSandbox}/bin/sandbox-network-probe-inner <<'PY'
    import os
    import socket
    import subprocess
    import sys

    loopback = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    loopback.bind(('127.0.0.1', 0))
    loopback.listen()
    name = f'sandbox-network-probe-{os.getpid()}'
    abstract = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    abstract.bind('\0' + name)
    abstract.listen()
    sys.exit(subprocess.run([sys.argv[1],
        f'--loopback-port={loopback.getsockname()[1]}', f'--abstract={name}']).returncode)
    PY
  '';
  sandbox = helpers.mkSandboxed {
    package = probe;
    name = "sandbox-isolation-probe";
    configDir = null;
    exportDesktopFiles = false;
    presets = [ "wayland" "audio" "controller" "portals" ];
  };
  bluetooth = helpers.mkSandboxed {
    package = probe;
    name = "sandbox-bluetooth-probe";
    executableName = "sandbox-isolation-probe";
    configDir = null;
    exportDesktopFiles = false;
    presets = [ "bluetooth" ];
  };
  # Never run; only its arguments are inspected.
  combined = helpers.mkSandboxed {
    package = probe;
    name = "sandbox-combined-probe";
    executableName = "sandbox-isolation-probe";
    configDir = null;
    exportDesktopFiles = false;
    presets = [ "network" "wayland" "x11" ];
    pathBinding = "file";
  };
  hostNetwork = helpers.mkSandboxed {
    package = probe;
    name = "sandbox-host-network-probe";
    executableName = "sandbox-isolation-probe";
    configDir = null;
    exportDesktopFiles = false;
    presets = [ "host-network" ];
  };
in
pkgs.runCommand "sandbox-runtime-isolation-test" { nativeBuildInputs = [ pkgs.python3 ]; } ''
  ${pkgs.python3}/bin/python3 - ${sandbox.nixpakLauncher} ${bluetooth.nixpakLauncher} ${combined.nixpakLauncher} ${hostNetwork.nixpakLauncher} <<'PY'
  import json
  from pathlib import Path
  import sys

  def launcher_config(launcher):
      return json.loads(Path(Path(launcher).read_text().splitlines()[1]).read_text())

  def load(launcher):
      config = launcher_config(launcher)
      return json.loads(Path(config['bwrap']['args']).read_text()), Path(config['dbusProxy']['args']).read_text()

  def setenv(args, key):
      for index in range(len(args) - 2):
          if args[index] == '--setenv' and args[index + 1] == key:
              return args[index + 2]
      return None

  def host_env(key):
      return {'type': 'env', 'key': key}

  args, proxy_args = load(sys.argv[1])
  # These are source paths, not merely environment-variable defaults.
  assert '/run/dbus' not in args, 'Raw system bus directory is mounted'
  assert '/run/dbus/system_bus_socket' not in args, 'Raw system bus socket is mounted'
  assert host_env('XDG_RUNTIME_DIR') not in args, 'Whole runtime directory is mounted'
  assert '/dev/uinput' not in args, 'Input injection device is mounted'
  assert args.count('/dev/input') == 1, 'Host input tree is mounted as a source'
  assert '/dev/sandbox-input' in args, 'Controller-only device tree is missing'
  assert host_env('SANDBOX_SOUND_SOCKET') in args, 'Filtered sound socket is missing'
  assert '/dev/snd' not in args and '/pipewire-0' not in json.dumps(args), 'The microphone is reachable'
  assert json.dumps(args).count('/pulse/native') == 2, 'The unfiltered sound socket is mounted'
  assert '--clearenv' in args, 'Applications inherit the host environment'
  assert '--talk=org.freedesktop.portal.Desktop' in proxy_args
  assert '--talk=org.freedesktop.portal.Documents' in proxy_args
  assert '--talk=org.freedesktop.portal.*' not in proxy_args, 'Portal namespace is unrestricted'
  assert 'org.gtk.vfs' not in proxy_args, 'Host GVfs is exposed'

  # The compositor's own socket is named by the host's WAYLAND_DISPLAY; the
  # sandbox gets the launcher's restricted one under a fixed name.
  assert 'WAYLAND_DISPLAY' not in json.dumps([arg for arg in args if isinstance(arg, dict)]), \
      'The unrestricted compositor socket is mounted'
  assert host_env('SANDBOX_WAYLAND_SOCKET') in args, 'Restricted Wayland socket is missing'
  assert setenv(args, 'WAYLAND_DISPLAY') == 'wayland-0'

  # The portal's document tree appears once, as a destination; its source is
  # this application's subtree.
  runtime_doc = {'a': host_env('XDG_RUNTIME_DIR'), 'b': '/doc', 'type': 'concat'}
  assert args.count(runtime_doc) == 1, 'The whole document portal tree is mounted'
  assert '/doc/by-app/com.sandboxed.sandbox-isolation-probe' in json.dumps(args)

  # No explicit OpenURI rule without network access.
  assert 'OpenURI' not in proxy_args, 'An offline sandbox may open links on the host'

  args, proxy_args = load(sys.argv[2])
  assert host_env('SANDBOX_SYSTEM_BUS_SOCKET') in args, 'Filtered system bus is missing'
  assert args.count('/run/dbus/system_bus_socket') == 1, 'Raw system bus socket is mounted'
  assert 'OpenURI' not in proxy_args, 'An offline sandbox may open links on the host'
  assert setenv(args, 'WAYLAND_DISPLAY') is None, 'Display variable without the preset'
  assert not [arg for arg in args if isinstance(arg, str) and arg.startswith('SANDBOX_')], \
      'Launcher variables are forwarded'

  args, proxy_args = load(sys.argv[3])
  assert 'OpenURI' in proxy_args, 'A networked sandbox cannot open links'
  # `network` gets its own namespace through pasta, never the host's.
  assert '--share-net' not in args, 'The network preset shares the host namespace'
  assert launcher_config(sys.argv[3])['pasta']['enable'], 'pasta is not started'
  # pasta's own file (nameserver = its DNS forwarder) is the only one mounted;
  # the host's names 127.0.0.53, the sandbox's own loopback here.
  assert args.count('/etc/resolv.conf') == 1, 'Host resolver (127.0.0.53) is mounted under pasta'
  source = args[args.index('/etc/resolv.conf') - 1]
  assert isinstance(source, str) and source.startswith('/nix/store/'), f'resolv.conf comes from {source}'
  assert setenv(args, 'XDG_SESSION_TYPE') == 'wayland', 'wayland and x11 presets disagree'
  assert setenv(args, 'DISPLAY') == host_env('DISPLAY')
  assert '/tmp/.X11-unix' not in args, 'The whole X11 socket directory is mounted'
  # Binds under /tmp and per-launch paths must come after the private /tmp.
  private_tmp = args.index('--tmpfs')
  for late in [host_env('SANDBOX_X11_SOCKET'),
               {'key': 'SANDBOX_PATH_0', 'or': '/.sandbox-unused-path-slot', 'type': 'env'}]:
      position = args.index(late)
      assert position > private_tmp and args[position - 1] == '--dev-bind-try', \
          f'{late} is mounted before the private /tmp'

  args, proxy_args = load(sys.argv[4])
  assert '--share-net' in args, 'host-network lost the host namespace'
  assert not launcher_config(sys.argv[4])['pasta']['enable']
  assert '/etc/resolv.conf' in args, 'host-network has no resolver configuration'
  assert 'OpenURI' in proxy_args, 'A networked sandbox cannot open links'
  PY
  mkdir -p "$out/bin"
  ln -s ${sandbox}/bin/sandbox-isolation-probe "$out/bin/sandbox-isolation-probe"
  ln -s ${bluetooth}/bin/sandbox-bluetooth-probe "$out/bin/sandbox-bluetooth-probe"
  ln -s ${networkProbe}/bin/sandbox-network-probe "$out/bin/sandbox-network-probe"
''
