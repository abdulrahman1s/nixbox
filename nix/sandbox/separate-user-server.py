"""System side of separate-user.nix, already running as the app's user.

Standard input is the connection from separate-user-client.py. Everything
read from it is untrusted: any program of the desktop user can connect.
"""
import json
import os
import re
import select
import signal
import socket
import stat
import subprocess
import sys
import traceback
from pathlib import Path

LIMIT = 256 * 1024

settings = json.loads(Path(sys.argv[1]).read_text())
connection = socket.socket(fileno=os.dup(0))

# Plain words only: no paths, which could name code or data to load.
WORD = re.compile(r"[A-Za-z0-9_.,:@+-]{1,256}")
ENVIRONMENT = {
    "TZ": re.compile(r"[A-Za-z0-9_+-]{1,64}(/[A-Za-z0-9_+-]{1,64}){0,2}"),
    **dict.fromkeys(
        ["LANG", "LANGUAGE", "XCURSOR_THEME", "XCURSOR_SIZE", "GTK_THEME", "DESKTOP_SESSION",
         "XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP", "XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID",
         "LC_ALL", "LC_CTYPE", "LC_COLLATE", "LC_MESSAGES", "LC_MONETARY", "LC_NUMERIC", "LC_TIME"],
        WORD,
    ),
}


class Refused(Exception):
    pass


def answer(**message):
    try:
        connection.sendall(json.dumps(message).encode())
    except OSError:
        pass


def read_request():
    connection.settimeout(10)
    data = b""
    while not data.endswith(b"\n"):
        chunk = connection.recv(65536)
        if not chunk or len(data) + len(chunk) > LIMIT:
            raise Refused("malformed request")
        data += chunk
    connection.settimeout(None)
    return json.loads(data)


def check_argument(argument):
    if not isinstance(argument, str) or any(ord(character) < 32 for character in argument):
        raise Refused("malformed argument")
    if re.match(r"https?://", argument, re.IGNORECASE):
        return argument
    if argument.startswith("file:///"):
        return argument
    if any(re.fullmatch(pattern, argument) for pattern in settings["allowedArgs"]):
        return argument
    raise Refused(f"refusing the argument {argument[:200]!r}")


def main():
    request = read_request()
    session = request["session"]
    if not isinstance(session, str) or not re.fullmatch(r"[A-Za-z0-9.-]{1,64}", session) or ".." in session:
        raise Refused("malformed session name")
    arguments = [check_argument(argument) for argument in request["args"]]
    environment = {
        key: value for key, value in request["env"].items()
        if key in ENVIRONMENT and isinstance(value, str) and ENVIRONMENT[key].fullmatch(value)
    }

    for variable, file in (("SANDBOX_WAYLAND_SOCKET", "wayland"),
                           ("SANDBOX_SOUND_SOCKET", "sound"),
                           ("SANDBOX_SESSION_BUS_SOCKET", "session-bus"),
                           ("SANDBOX_SYSTEM_BUS_SOCKET", "system-bus")):
        path = Path(settings["runDir"], "session", session, file)
        try:
            if stat.S_ISSOCK(path.lstat().st_mode):
                environment[variable] = str(path)
        except OSError:
            pass
    if "SANDBOX_SESSION_BUS_SOCKET" not in environment:
        raise Refused("the session's sockets are unavailable")

    for key in ("HOME", "USER", "LOGNAME", "XDG_RUNTIME_DIR", "SANDBOX_HOST_UID", "SANDBOX_HOST_GID"):
        environment[key] = os.environ[key]
    system = "/run/current-system/sw"
    environment.update(
        PATH=system + "/bin",
        XDG_SESSION_TYPE="wayland",
        XDG_DATA_DIRS=f"/etc/profiles/per-user/{environment['USER']}/share:{system}/share",
        LOCALE_ARCHIVE=system + "/lib/locale/locale-archive",
        TZDIR="/etc/zoneinfo",
    )

    # The home directory links to these.
    for suffix in sys.argv[2:]:
        Path(environment["HOME"] + suffix).resolve().mkdir(mode=0o700, parents=True, exist_ok=True)

    app = subprocess.Popen([settings["nixpakLauncher"], *arguments],
                           env=environment, cwd=environment["HOME"], stdin=subprocess.DEVNULL)
    finished = os.pidfd_open(app.pid)
    signal.signal(signal.SIGTERM, lambda *_: app.terminate())

    # The session went away: its sockets are gone, so the app cannot go on.
    ready, _, _ = select.select([finished, connection], [], [])
    if finished not in ready:
        app.terminate()
        try:
            app.wait(8)
        except subprocess.TimeoutExpired:
            app.kill()
    status = app.wait()
    answer(status=status if status >= 0 else 128 - status)


try:
    main()
except Refused as error:
    print(f"{settings['name']}: {error}", file=sys.stderr)
    answer(error=str(error))
except (ValueError, KeyError, TypeError, AttributeError, OSError):
    traceback.print_exc()
    answer(error="the launch request failed (see the system journal)")
