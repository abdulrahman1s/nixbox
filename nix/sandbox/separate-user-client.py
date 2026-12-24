"""Session side of separate-user.nix: ask the system service to start the app.

Stays connected while the app runs. The service stops the app when this
connection closes, and answers with the exit status when the app ends.
"""
import json
import os
import re
import socket
import subprocess
import sys
from pathlib import Path
from urllib.parse import unquote, urlsplit

settings = json.loads(Path(sys.argv[1]).read_text())
name = settings["name"]


def fail(message):
    print(f"{name}: {message}", file=sys.stderr)
    # Usually started from a launcher or a file manager, without a terminal.
    try:
        subprocess.run(["notify-send", "--app-name", name, name, message], timeout=5, check=False)
    except (OSError, subprocess.TimeoutExpired):
        pass
    sys.exit(1)


def resolve(argument):
    """Turn a path or file link into a link the app can open."""
    if argument.startswith("file:"):
        path = Path(unquote(urlsplit(argument).path))
    elif argument.startswith("-") or re.match(r"[A-Za-z][A-Za-z0-9+.-]*:", argument):
        return argument
    elif Path(argument).exists():
        path = Path(argument)
    else:
        return argument
    path = path.resolve()
    folders = [settings["home"] + suffix for suffix in settings["shared"]]
    # The store is readable in every sandbox.
    if not path.is_relative_to("/nix/store") and not any(path.is_relative_to(folder) for folder in folders):
        fail(f"cannot open {path}: only files in its shared folders are visible to it")
    return path.as_uri()


FORWARDED = re.compile(
    r"LANG|LANGUAGE|LC_[A-Z]+|TZ|XCURSOR_(THEME|SIZE)|GTK_THEME|DESKTOP_SESSION"
    r"|XDG_(CURRENT_DESKTOP|SESSION_DESKTOP|ACTIVATION_TOKEN)|DESKTOP_STARTUP_ID"
)
request = {
    "session": Path(os.environ["SANDBOX_SCRATCH"]).name,
    "env": {key: value for key, value in os.environ.items() if FORWARDED.fullmatch(key) and value},
    "args": [resolve(argument) for argument in sys.argv[2:]],
}

connection = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
try:
    connection.connect(settings["runDir"] + "/launch.sock")
    connection.sendall(json.dumps(request).encode() + b"\n")
    answer = b""
    while chunk := connection.recv(4096):
        answer += chunk
except OSError as error:
    fail(f"the launch service is unavailable: {error}")
if not answer:
    fail("could not be started, or was stopped (see the system journal)")
result = json.loads(answer)
if "error" in result:
    fail(result["error"])
sys.exit(result["status"])
