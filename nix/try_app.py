"""Start a sandboxed app once where nobody sees it, and tell what happened.

    try_app.py <program>     prints one line of JSON

The app gets its real sandbox, but everything around it is private and thrown
away afterwards: a compositor without a screen, a D-Bus session, a runtime
directory (so no sound server and no keyring) and an empty home folder.
added-apps.nix leaves the camera, sound and USB out of this sandbox.
"""

import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

WAIT, SETTLE = 25, 3  # seconds for a window, and to keep it


def windows():
    result = subprocess.run(["swaymsg", "-t", "get_tree"], capture_output=True, text=True)
    found, nodes = [], [json.loads(result.stdout)] if result.returncode == 0 else []
    while nodes:
        node = nodes.pop()
        nodes += node.get("nodes", []) + node.get("floating_nodes", [])
        if node.get("pid"):
            found.append(node.get("name") or "")
    return found


def inside(program, report):
    """Runs in the private session, next to the compositor."""
    result = {"tried": False, "window": None, "exit": None, "log": ""}
    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    with open(runtime / "sway.log", "w") as log:
        sway = subprocess.Popen(["sway", "--unsupported-gpu", "--config", str(runtime / "sway.conf")], stdout=log, stderr=log)
    try:
        ready = runtime / "session.json"
        for _ in range(100):
            if ready.exists() and ready.read_text().endswith("}\n"):
                break
            time.sleep(0.1)
        else:
            result["log"] = (runtime / "sway.log").read_text()[-2000:]
            return result
        os.environ.update({name: value for name, value in json.loads(ready.read_text()).items() if value})
        with open(runtime / "app.log", "w") as log:
            app = subprocess.Popen([program], stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
        result["tried"], end, seen = True, time.monotonic() + WAIT, None
        while time.monotonic() < end:
            result["exit"] = app.poll()
            if result["exit"] is not None:
                break
            if found := windows():
                result["window"] = max(found, key=len) or "no title"
                seen = seen or time.monotonic()
                if time.monotonic() - seen >= SETTLE:
                    break
            time.sleep(0.3)
        if app.poll() is None:
            os.killpg(app.pid, signal.SIGTERM)
            try:
                app.wait(5)
            except subprocess.TimeoutExpired:
                os.killpg(app.pid, signal.SIGKILL)
        result["log"] = (runtime / "app.log").read_text(errors="replace")[-6000:]
        return result
    finally:
        Path(report).write_text(json.dumps(result))
        sway.terminate()


def main(program):
    # Socket paths must stay short, so not below the usual temporary folder.
    base = os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}"
    runtime, home = Path(tempfile.mkdtemp(prefix="try-", dir=base)), Path(tempfile.mkdtemp(prefix="try-app-home-"))
    report = runtime / "report.json"
    try:
        names = ("WAYLAND_DISPLAY", "DISPLAY", "SWAYSOCK")
        (runtime / "sway.conf").write_text("xwayland enable\nexec " + os.environ["TRY_PYTHON"] + f" -c 'import json, os; "
                                           f"open(\"{runtime}/session.json\", \"w\").write(json.dumps({{n: os.environ.get(n) for n in {json.dumps(names)}}}) + \"\\n\")'\n")
        environment = {
            "HOME": str(home), "XDG_RUNTIME_DIR": str(runtime), "PATH": os.environ["PATH"], "USER": os.environ.get("USER", ""), "LOGNAME": os.environ.get("USER", ""),
            "LANG": "C.UTF-8", "XDG_DATA_DIRS": os.environ["TRY_DATA_DIRS"] + ":/run/current-system/sw/share", "XDG_CURRENT_DESKTOP": "sway",
            "WLR_BACKENDS": "headless", "WLR_LIBINPUT_NO_DEVICES": "1", "LOCALE_ARCHIVE": "/run/current-system/sw/lib/locale/locale-archive",
        }
        session = subprocess.Popen(["dbus-run-session", "--", sys.executable, "-I", __file__, "--inside", program, str(report)],
                                   env=environment, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
        signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
        try:
            session.wait(WAIT + 30)
        except subprocess.TimeoutExpired:
            pass
        finally:
            try:
                os.killpg(session.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
        print(report.read_text() if report.exists() else json.dumps({"tried": False, "window": None, "exit": None, "log": ""}))
    finally:
        # The document portal's mount, then everything the app left behind.
        subprocess.run(["fusermount3", "-uz", str(runtime / "doc")], capture_output=True)
        time.sleep(0.3)
        for folder in (runtime, home):
            shutil.rmtree(folder, ignore_errors=True)


if sys.argv[1] == "--inside":
    inside(*sys.argv[2:])
else:
    main(sys.argv[1])
