# separate-user.nix in a virtual machine: the parts that need root, a second
# user and a real session, which neither a build nor a probe can check.
{ pkgs, nixpak }:
let
  helpers = import ../. { inherit pkgs nixpak; hostUser = "alice"; };

  # Reports what the app sees, then stays up until told to stop.
  app = pkgs.writeShellScriptBin "vault" ''
    exec ${pkgs.python3.withPackages (p: [ p.jeepney ])}/bin/python3 - "$@" <<'PY'
    import json, os, socket, subprocess, sys, threading, time
    from pathlib import Path
    from jeepney import DBusAddress, new_method_call
    from jeepney.io.blocking import open_dbus_connection

    home = Path.home()
    report = {"args": sys.argv[1:], "uid": os.getuid(), "env": dict(os.environ)}
    (home / ".config/vault").joinpath("secret").write_text("history")
    downloads = home / "Downloads"
    report["downloads"] = sorted(p.name for p in downloads.iterdir())
    report["owner"] = (downloads / "mine.txt").stat().st_uid
    (downloads / "saved.txt").write_text("from the app")
    report["home"] = sorted(p.name for p in home.iterdir())
    program = downloads / "program"
    try:
        subprocess.run([str(program)], check=True)
        report["exec"] = True
    except PermissionError:
        report["exec"] = False
    try:
        (home / ".config/readonly/file").write_text("x")
        report["readonly"] = False
    except OSError:
        report["readonly"] = True

    display = socket.socket(socket.AF_UNIX)
    display.connect(os.environ["XDG_RUNTIME_DIR"] + "/" + os.environ["WAYLAND_DISPLAY"])
    pulse = subprocess.run(["${pkgs.pulseaudio}/bin/pactl", "info"], capture_output=True, text=True, timeout=10)
    report["pulse"] = pulse.stdout + pulse.stderr
    recording = subprocess.run(["${pkgs.pulseaudio}/bin/parec", "--raw"], capture_output=True, text=True, timeout=10)
    report["recording"] = recording.stderr

    bus = open_dbus_connection("SESSION", enable_fds=True)
    def call(name, path, interface, method, signature="", body=()):
        reply = bus.send_and_get_reply(new_method_call(
            DBusAddress(path, name, interface), method, signature, body), timeout=20)
        return [reply.header.message_type.name, repr(reply.body)]
    portal = ("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop")
    report["systemd"] = call("org.freedesktop.systemd1", "/org/freedesktop/systemd1",
        "org.freedesktop.DBus.Peer", "Ping")
    report["chooser"] = call(*portal, "org.freedesktop.portal.FileChooser", "OpenFile",
        "ssa{sv}", ("", "", {}))
    report["settings"] = call(*portal, "org.freedesktop.portal.Settings", "ReadAll", "as", ([],))
    report["show"] = call("org.freedesktop.FileManager1", "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1", "ShowItems", "ass", ([(downloads / "saved.txt").as_uri()], ""))
    key = Path(downloads / "transfer-key")
    if key.exists():
        report["paste"] = call("org.freedesktop.portal.Documents", "/org/freedesktop/portal/documents",
            "org.freedesktop.portal.FileTransfer", "RetrieveFiles", "sa{sv}", (key.read_text(), {}))
    # Takes links the way Chromium does, for `handoff`.
    listening = Path(os.environ["TMPDIR"], "org.example")
    listening.mkdir(exist_ok=True)
    (listening / "SingletonSocket").unlink(missing_ok=True)
    listener = socket.socket(socket.AF_UNIX)
    listener.bind(str(listening / "SingletonSocket"))
    listener.listen()
    link = home / ".config/vault/SingletonSocket"
    link.unlink(missing_ok=True)
    link.symlink_to(listening / "SingletonSocket")
    def take():
        while True:
            connection = listener.accept()[0]
            message = b"".join(iter(lambda: connection.recv(4096), b""))
            with open(downloads / "handed", "a") as handed:
                handed.write(json.dumps(message.decode().split("\0")) + "\n")
            connection.sendall(b"SHUTDOWN" if (downloads / "ending").exists() else b"ACK")
            connection.close()
    threading.Thread(target=take, daemon=True).start()

    (downloads / "report.tmp").write_text(json.dumps(report))
    (downloads / "report.tmp").rename(downloads / "report.json")
    while not (downloads / "stop").exists():
        time.sleep(0.2)
    sys.exit(7)
    PY
  '';

  vault = helpers.mkSandboxed {
    package = app;
    name = "vault";
    exportDesktopFiles = false;
    presets = [ "host-network" "wayland" "audio" "separate-user-portals" ];
    homeBinds.rw = [ "/Downloads" ];
    homeBinds.ro = [ "/.config/readonly" ];
    beforeStart = "echo started >> /tmp/before-start && false";
    extraPerms = { sloth, ... }: {
      bubblewrap.env.TMPDIR = "/run/vault-singleton";
      bubblewrap.bind.rw = [
        [ (sloth.mkdir (sloth.concat' sloth.homeDir "/.config/vault/singleton")) "/run/vault-singleton" ]
      ];
    };
    separateUser = {
      handoff = {
        profile = "/.config/vault";
        inside = "/run/vault-singleton";
        outside = "/.config/vault/singleton";
      };
      adopt = {
        move = [ "/.config/vault" ];
        lock = [ "/.cache/vault" ];
        running = "--old-vault( |$)";
      };
      shared.rw = [ "/Downloads" ];
      shared.ro = [ "/.config/readonly" ];
      allowedArgs = [ "--incognito" ];
    };
  };

  # A second app: its own user, the `network` preset, and data from an earlier
  # system user.
  other = helpers.mkSandboxed {
    package = pkgs.writeShellScriptBin "other" ''
      cat "$HOME/.config/other/kept" > "$HOME/Downloads/other"
      cat /proc/net/dev >> "$HOME/Downloads/other"
      ls /var/lib/sandboxed/vault >> "$HOME/Downloads/other" 2>&1 || echo refused >> "$HOME/Downloads/other"
    '';
    name = "other";
    exportDesktopFiles = false;
    presets = [ "network" ];
    extraPackages = [ pkgs.coreutils ];
    homeBinds.rw = [ "/Downloads" ];
    separateUser = {
      shared.rw = [ "/Downloads" ];
      adopt.state = "/var/lib/other-before";
    };
  };

  python = pkgs.python3.withPackages (p: [ p.jeepney ]);

  # Stands in for the file manager and records what it is asked to show, and
  # offers a file the way one copied in a file manager is offered.
  fileManager = pkgs.writeScript "file-manager" ''
    #!${python}/bin/python3
    import os
    from jeepney import DBusAddress, MessageType, new_method_call, new_method_return
    from jeepney.bus_messages import message_bus
    from jeepney.io.blocking import open_dbus_connection
    bus = open_dbus_connection("SESSION", enable_fds=True)
    bus.send_and_get_reply(message_bus.RequestName("org.freedesktop.FileManager1"))
    documents = DBusAddress("/org/freedesktop/portal/documents",
        "org.freedesktop.portal.Documents", "org.freedesktop.portal.FileTransfer")
    key = bus.send_and_get_reply(new_method_call(documents, "StartTransfer", "a{sv}", ({},))).body[0]
    file = os.open("/home/alice/Downloads/mine.txt", os.O_PATH)
    bus.send_and_get_reply(new_method_call(documents, "AddFiles", "saha{sv}", (key, [file], {})))
    open("/home/alice/Downloads/transfer-key", "w").write(key)
    while True:
        message = bus.receive()
        if message.header.message_type is MessageType.method_call:
            open("/tmp/shown", "a").write(repr(message.body))
            bus.send(new_method_return(message))
  '';
in
pkgs.testers.runNixOSTest {
  name = "sandbox-separate-user";
  nodes.machine = {
    imports = [ vault.module other.module ];
    users.groups.before = { };
    users.users.before = { isSystemUser = true; group = "before"; };
    virtualisation.memorySize = 2048;
    virtualisation.cores = 2;
    users.users.alice = {
      isNormalUser = true;
      uid = 1000;
      linger = true;
      packages = [ vault other ];
    };
    i18n.defaultLocale = "en_US.UTF-8";
    time.timeZone = "Africa/Cairo";
    services.pipewire = { enable = true; pulse.enable = true; };
    hardware.graphics.enable = true;
    programs.sway.enable = true;
    xdg.portal = { enable = true; wlr.enable = true; config.common.default = "gtk"; };
    environment.systemPackages = [ pkgs.jq ];
  };
  testScript = ''
    import json
    import shlex

    def alice(command):
        return ("runuser -u alice -- env XDG_RUNTIME_DIR=/run/user/1000 HOME=/home/alice "
            "DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus WAYLAND_DISPLAY=wayland-1 "
            "PATH=/etc/profiles/per-user/alice/bin:/run/wrappers/bin:/run/current-system/sw/bin "
            "sh -c " + shlex.quote("cd /home/alice; " + command))

    def wait_for_report(unit):
        """Until the app reports, or its launcher has ended without one."""
        machine.succeed(f"""timeout 45 sh -c 'until test -e /home/alice/Downloads/report.json; do
          if journalctl -b _SYSTEMD_USER_UNIT={unit}.service --no-pager | grep -v ld.so | grep -q "vault: "; then exit 1; fi
          sleep 0.3; done' || {{ journalctl -b --no-pager | grep -vE "ld.so|duplicate name" | tail -40 >&2; exit 1; }}""")

    machine.wait_for_unit("multi-user.target")
    machine.wait_for_file("/run/user/1000/bus")
    machine.succeed(alice("""
      mkdir -p Downloads .config/readonly
      echo hello > Downloads/mine.txt
      echo hello > private.txt
      printf '#!/bin/sh\n' > Downloads/program; chmod +x Downloads/program
      systemd-run --user --unit=sway -E WLR_BACKENDS=headless -E WLR_RENDERER=pixman \
        -E WLR_LIBINPUT_NO_DEVICES=1 -E PATH="$PATH" sway -c /dev/null
      systemd-run --user --unit=files ${fileManager}
    """))
    machine.wait_for_file("/run/user/1000/wayland-1")
    # The portal belongs to a graphical session.
    machine.succeed(alice("""
      systemctl --user set-environment WAYLAND_DISPLAY=wayland-1 XDG_CURRENT_DESKTOP=sway
      systemctl --user start nixos-fake-graphical-session.target
      systemctl --user start xdg-desktop-portal.service
    """))
    machine.wait_for_file("/home/alice/Downloads/transfer-key")

    with subtest("old data moves only once the old app is closed"):
        machine.succeed(alice("""
          mkdir -p .config/vault/deep .cache/vault; echo old-history > .config/vault/deep/old
          ln -s x .config/vault/SingletonLock; echo page > .cache/vault/page
          systemd-run --user --unit=old bash -c 'exec -a sleep sleep 300 & wait' --old-vault
        """))
        machine.succeed("install -d -o sandboxed-vault -g sandboxed-vault -m 0700 /var/lib/sandboxed/vault /var/lib/sandboxed/vault/.config /var/lib/sandboxed/vault/.config/vault; echo t > /var/lib/sandboxed/vault/.config/vault/trial")
        assert "close the old vault" in machine.fail(alice("timeout 20 vault 2>&1"))
        assert "old-history" in machine.succeed(alice("cat .config/vault/deep/old"))
        machine.succeed(alice("systemctl --user stop old"))

    launch = "LD_PRELOAD=/tmp/evil.so TZ=Africa/Cairo vault --incognito Downloads/mine.txt https://example.org/"
    machine.succeed(alice(f"systemd-run --user --unit=vault -p RemainAfterExit=yes -E PATH=\"$PATH\" -E WAYLAND_DISPLAY=wayland-1 sh -c '{launch}'"))
    wait_for_report("vault")
    report = json.loads(machine.succeed("cat /home/alice/Downloads/report.json"))
    print(json.dumps(report, indent=1))

    with subtest("the desktop user cannot reach the app's data or memory"):
        machine.succeed("grep -q history /var/lib/sandboxed/vault/.config/vault/secret")
        machine.fail(alice("ls /var/lib/sandboxed/vault"))
        machine.succeed("grep -q old-history /var/lib/sandboxed/vault/.config/vault/deep/old")
        assert machine.succeed("stat -c %U /var/lib/sandboxed/vault/.config/vault/deep/old").strip() == "sandboxed-vault"
        machine.fail("test -L /var/lib/sandboxed/vault/.config/vault/SingletonLock")
        machine.succeed("test -e /var/lib/sandboxed/vault/.config/vault.before-*/trial")
        machine.fail(alice("cat .config/vault/deep/old"))
        machine.fail(alice("cat .cache/vault/page"))
        machine.succeed("grep -q old-history /home/alice/.config/vault/deep/old")
        pid = machine.succeed("pgrep -u sandboxed-vault -f 'python3 - --incognito' | tail -1").strip()
        machine.succeed(f"test -d /proc/{pid}/root/home/alice")
        machine.fail(alice(f"ls /proc/{pid}/root/"))
        machine.fail(alice(f"cat /proc/{pid}/environ"))
        machine.fail(alice(f"head -c 1 /proc/{pid}/mem"))
        machine.fail(alice(f"kill {pid}"))

    with subtest("the app sees only what it was given"):
        assert report["uid"] == 1000 and report["owner"] == 1000, "IDs are not translated"
        assert "private.txt" not in report["home"], report["home"]
        assert "mine.txt" in report["downloads"]
        assert not report["exec"], "shared folders are executable"
        assert report["readonly"], "a read-only folder is writable"
        assert "LD_PRELOAD" not in report["env"], "code can be injected through the environment"
        assert report["env"]["TZ"] == "Africa/Cairo"

    with subtest("files the app saves belong to the desktop user"):
        assert machine.succeed("stat -c %U:%G /home/alice/Downloads/saved.txt").strip() == "alice:users"
        machine.succeed(alice("echo more >> Downloads/saved.txt"))

    with subtest("desktop integration works, filtered"):
        assert "Server Name" in report["pulse"], report["pulse"]
        assert "Access denied" in report["recording"], report["recording"]
        assert report["settings"][0] == "method_return", report["settings"]
        assert report["show"][0] == "method_return", report["show"]
        machine.succeed("grep -q file:///home/alice/Downloads/saved.txt /tmp/shown")
        assert "/home/alice/Downloads/mine.txt" in report["paste"][1], report["paste"]
        assert report["systemd"][0] == "error", "the session bus is not filtered"
        assert report["chooser"][0] == "error", "the portal file chooser is offered"

    with subtest("links and files pass, options do not"):
        assert report["args"] == ["--incognito", "file:///home/alice/Downloads/mine.txt", "https://example.org/"]
        for argument in ["--remote-debugging-port=9222", "--load-extension=/tmp", "--incognito=x", "javascript:1", "private.txt"]:
            output = machine.fail(alice(f"timeout 20 vault {argument} 2>&1"))
            assert "refusing" in output or "shared folders" in output, output
        # The checks above are the client's as well; the service has its own.
        evil = json.dumps({"session": "../../x", "env": {}, "args": []})
        output = machine.succeed(alice(f"echo '{evil}' | timeout 20 ${pkgs.socat}/bin/socat -t 15 - UNIX-CONNECT:/run/sandboxed/vault/launch.sock"))
        assert "malformed session" in output, output
        machine.fail("runuser -u nobody -- ${pkgs.socat}/bin/socat - UNIX-CONNECT:/run/sandboxed/vault/launch.sock")

    with subtest("a running app takes links without a second sandbox"):
        def handed():
            return [json.loads(line) for line in machine.succeed("cat /home/alice/Downloads/handed 2>/dev/null || true").splitlines()]

        def starts():
            return int(machine.succeed("journalctl -b --no-pager -o cat -u 'sandboxed-vault@*' | grep -c '^Started' || true"))

        def ask(request):
            """What the service answers to a program that skips the client."""
            machine.succeed("rm -f /tmp/request; touch /tmp/request; chmod 644 /tmp/request")
            for start in range(0, len(request), 50000):
                machine.succeed(f"printf %s {shlex.quote(request[start:start + 50000])} >> /tmp/request")
            return machine.succeed(alice("(cat /tmp/request; echo) | timeout 20 ${pkgs.socat}/bin/socat -t 15 - UNIX-CONNECT:/run/sandboxed/vault/handoff.sock 2>/dev/null || true"))

        before, seen = starts(), len(handed())
        assert before > 0
        machine.succeed(alice("XDG_ACTIVATION_TOKEN=focus-1 vault --incognito 'https://example.org/?q=a b'"))
        machine.succeed(alice("vault"))
        # Also without a session around it: nothing of the session is used.
        machine.succeed("runuser -u alice -- env -i ${vault}/bin/vault HTTPS://example.org/")
        assert handed()[seen:] == [
            ["START", "/", "handoff", "--xdg-activation-token=focus-1", "--incognito", "https://example.org/?q=a b"],
            ["START", "/", "handoff"],
            ["START", "/", "handoff", "HTTPS://example.org/"],
        ], handed()
        assert starts() == before, "a second sandbox was started"
        count = "wc -l < /tmp/before-start"
        earlier = int(machine.succeed(count))
        machine.succeed(alice("vault"))
        assert int(machine.succeed(count)) == earlier + 1, "beforeStart did not run once"

    with subtest("the shortcut takes nothing the usual way refuses"):
        assert ask(json.dumps({"arguments": ["https://example.org/"]})) == "taken"
        seen = len(handed())
        for argument in [
            "--remote-debugging-port=9222", "--load-extension=/tmp", "--incognito=x", "--incognito\n",
            "javascript:1", "file:///etc/passwd", "/etc/passwd", "vault://settings", "",
            "https://example.org/\0--load-extension=/tmp", "--incognito\0--remote-debugging-port=9222",
        ]:
            for arguments in [[argument], ["https://example.org/", argument]]:
                assert ask(json.dumps({"arguments": arguments})) == "", argument
        for request in [
            "", "[]", "{}", "null", "x" * 200000, json.dumps({"arguments": "--incognito"}), json.dumps({"arguments": [["--incognito"]]}),
            json.dumps({"arguments": ["https://example.org/" + "a" * 40000]}),
            json.dumps({"arguments": [], "singleton": {"profile": "/tmp"}}),
        ]:
            assert ask(request) == "", request[:200]
        assert len(handed()) == seen, handed()[seen:]
        # An unusable token is left out, and cannot bring an argument with it.
        assert ask(json.dumps({"arguments": [], "activation": "a\0--load-extension=/tmp"})) == "taken"
        assert handed()[seen:] == [["START", "/", "handoff"]]
        # The checks above need a service that still answers.
        assert ask(json.dumps({"arguments": ["--incognito"]})) == "taken"
        for other_user in ["nobody", "sandboxed-other"]:
            machine.fail(f"runuser -u {other_user} -- ${pkgs.socat}/bin/socat - UNIX-CONNECT:/run/sandboxed/vault/handoff.sock </dev/null")

    with subtest("a silent client keeps nobody else waiting"):
        machine.succeed(alice("systemd-run --user --unit=silent ${pkgs.bash}/bin/bash -c 'for i in 1 2 3 4 5; do ${pkgs.socat}/bin/socat PIPE UNIX-CONNECT:/run/sandboxed/vault/handoff.sock & done; wait'"))
        machine.succeed(alice("timeout 5 vault https://example.org/"))
        machine.succeed(alice("systemctl --user stop silent || true"))

    with subtest("the service that hands over can do nothing else"):
        pid = machine.succeed("systemctl show nixbox-handoff-vault -p MainPID --value").strip()
        status = machine.succeed(f"cat /proc/{pid}/status")
        assert "CapEff:\t0000000000000000" in status and "NoNewPrivs:\t1" in status and "Seccomp:\t2" in status, status
        assert machine.succeed(f"stat -c %U /proc/{pid}").strip() == "sandboxed-vault"
        inside = f"nsenter -t {pid} -m -n --setuid $(id -u sandboxed-vault) --setgid $(id -g sandboxed-vault) "
        machine.fail(inside + "touch /var/lib/sandboxed/vault/.config/vault/written")
        machine.fail(inside + "ls /home/alice/Downloads")
        assert "eth0" not in machine.succeed(f"nsenter -t {pid} -n cat /proc/net/dev")

    with subtest("a link to another socket is not followed"):
        profile = "/var/lib/sandboxed/vault/.config/vault"
        original = machine.succeed(f"readlink {profile}/SingletonSocket").strip()
        machine.succeed("systemd-run --unit=trap ${pkgs.socat}/bin/socat UNIX-LISTEN:/run/trap,mode=666,fork SYSTEM:'echo x >> /run/trapped; printf ACK'")
        machine.wait_for_file("/run/trap")
        for target in ["/run/trap", "/run/vault-singleton/../trap", "/run/vault-singleton/../../../../../../../run/trap"]:
            machine.succeed(f"ln -sfn {target} {profile}/SingletonSocket")
            assert ask(json.dumps({"arguments": []})) == "", target
        machine.fail("test -e /run/trapped")
        machine.succeed(f"ln -sfn {original} {profile}/SingletonSocket")
        assert ask(json.dumps({"arguments": []})) == "taken"

    with subtest("what the running app does not take starts the usual way"):
        before = starts()
        machine.succeed(alice("touch Downloads/ending; rm Downloads/report.json"))
        machine.succeed(alice("systemd-run --user --unit=usual -E PATH=\"$PATH\" -E WAYLAND_DISPLAY=wayland-1 vault https://example.org/"))
        wait_for_report("usual")
        assert starts() == before + 1
        assert json.loads(machine.succeed("cat /home/alice/Downloads/report.json"))["args"] == ["https://example.org/"]
        machine.succeed(alice("rm Downloads/ending; systemctl --user stop usual"))

    with subtest("a second app has its own user, network and data"):
        machine.succeed("install -d -o before -g before -m 0700 /var/lib/other-before /var/lib/other-before/.config /var/lib/other-before/.config/other; echo kept-data > /var/lib/other-before/.config/other/kept; chown before /var/lib/other-before/.config/other/kept")
        machine.succeed("systemd-run --uid=before --unit=before sleep 300")
        assert "close the old other" in machine.fail(alice("timeout 20 other 2>&1"))
        machine.succeed("systemctl stop before")
        machine.succeed(alice("timeout 30 other"))
        seen = machine.succeed("cat /home/alice/Downloads/other")
        assert "kept-data" in seen and "eth0" in seen and "refused" in seen, seen
        assert machine.succeed("stat -c %U /var/lib/sandboxed/other/.config/other/kept").strip() == "sandboxed-other"
        machine.succeed("test -e /var/lib/other-before/.config/other/kept")
        machine.fail(alice("ls /var/lib/sandboxed/other"))

    # The service that hands links over stays.
    running = "ps -u sandboxed-vault -o comm= | grep -vx nixbox-handoff"
    with subtest("the exit status comes back and nothing is left behind"):
        machine.succeed(alice("touch Downloads/stop"))
        machine.wait_until_succeeds(alice("systemctl --user show vault -p ExecMainStatus | grep -q '=7'"), timeout=20)
        machine.wait_until_fails(running, timeout=20)
        assert machine.succeed("ls /run/sandboxed/vault/session").strip() == ""

    with subtest("the app stops when the session side dies"):
        machine.succeed(alice("rm Downloads/stop Downloads/report.json; systemctl --user stop vault"))
        machine.succeed(alice("systemd-run --user --unit=again -E PATH=\"$PATH\" -E WAYLAND_DISPLAY=wayland-1 vault"))
        wait_for_report("again")
        machine.succeed(alice("systemctl --user kill --signal=KILL again"))
        machine.wait_until_fails(running, timeout=20)
  '';
}
