"""Working out what a system update changes, step by step.

Nix does this in one silent command that can take minutes: it downloads the
package sources, reads the configuration, and asks the caches what they have.
Its machine-readable log tells which of these it is doing.
"""

import json
import re
import subprocess
import threading
import time
import urllib.parse
from concurrent.futures import ThreadPoolExecutor

from . import cache
from .engine import SYSTEM_ATTR

MERGE, SOURCES, READ, ASK, LOOKUP = "merge", "sources", "read", "ask", "lookup"
# (step, name, share of the whole bar); the shares follow the usual times.
STEPS = ((MERGE, "Get the new version", 0.05), (SOURCES, "Download package sources", 0.30),
         (READ, "Read your configuration", 0.40), (ASK, "Ask the caches what they have", 0.10),
         (LOOKUP, "Look up the downloads", 0.15))
TITLES = {step: title for step, title, _share in STEPS}
FILES, PACKAGES = 7000, 1500  # when nothing is known from the last time
START, RESULT = "start", "result"
TRANSFER, QUERY, PROGRESS = 101, 109, 105


def overall(step, fraction):
    """How far the whole preparation is."""
    share = 0.0
    for name, _title, part in STEPS:
        if name == step:
            return share + part * min(1.0, fraction)
        share += part
    return 1.0


def event(line):
    """One event of Nix's internal-json log, or None for other text."""
    if not line.startswith("@nix "):
        return None
    try:
        return json.loads(line[5:])
    except ValueError:
        return {}


def plain(text):
    return re.sub(r"\x1b\[[0-9;]*m", "", text)


class Reader:
    """Follows the evaluation. `report(step, fraction, text)`."""

    def __init__(self, report, files=FILES, packages=PACKAGES):
        self.report, self.step, self.text = report, READ, []
        self.expected = {READ: files, ASK: packages}
        self.files, self.asked = 0, set()

    def line(self, line):
        found = event(line)
        if found is None:
            self.text.append(line)
            return
        action = found.get("action")
        if action == "msg":
            text = found.get("msg", "")
            if text.startswith("evaluating file "):
                self.files += 1
                self._tell(self.files, f"{self.files:,} files read")
            elif found.get("level", 9) <= 1:
                self.text.append(plain(text))
        elif action == START and found.get("text", "").startswith("querying info about missing"):
            self.step = ASK
            self._tell(0, "")
        elif action == START and found.get("type") == QUERY and self.step == ASK:
            self.asked.add(found["fields"][0])
            self._tell(len(self.asked), f"{len(self.asked):,} packages checked")

    def _tell(self, done, text):
        # Last time's number is only a guide, so the end stays open.
        self.report(self.step, min(0.98, done / max(1, self.expected[self.step])), text)


def inputs(lock):
    """{name: address} of the inputs the flake names itself, as far as they
    can be downloaded apart from the evaluation."""
    nodes, found = lock["nodes"], {}
    for name, node in nodes[lock["root"]]["inputs"].items():
        locked = nodes[node].get("locked", {}) if isinstance(node, str) else {}
        if locked.get("type") == "github" and {"owner", "repo", "rev", "narHash"} <= locked.keys() and not locked.get("dir"):
            found[name] = f"github:{locked['owner']}/{locked['repo']}/{locked['rev']}?narHash={urllib.parse.quote(locked['narHash'], safe='')}"
    return found


class Sources:
    """Downloads the package sources side by side. The evaluation would get
    them one after another; it still does for any that fails here."""

    def __init__(self, control, report):
        self.control, self.report = control, report
        self.lock, self.bytes, self.busy, self.done = threading.Lock(), {}, [], 0

    def fetch(self, wanted):
        def one(name):
            with self.lock:
                self.busy.append(name)
            try:
                self._run(name, wanted[name])
            finally:
                with self.lock:
                    self.busy.remove(name)
                    self.done += 1
                self._tell(len(wanted))

        self.total = len(wanted)
        with ThreadPoolExecutor(max_workers=6) as pool:
            list(pool.map(one, wanted))
        self.control.check()

    def _run(self, name, address):
        if self.control.stopped.is_set():
            return
        try:
            process = subprocess.Popen(
                ["nix", "flake", "prefetch", address, "--extra-experimental-features", "nix-command flakes", "--log-format", "internal-json", "-v"],
                stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True, errors="replace")
        except OSError:
            return
        finished = threading.Event()

        def watch():
            while not finished.wait(0.2):
                if self.control.stopped.is_set():
                    process.terminate()
                    return

        threading.Thread(target=watch, daemon=True).start()
        transfers = set()
        with process:
            for line in process.stderr:
                found = event(line) or {}
                if found.get("action") == START and found.get("type") == TRANSFER:
                    transfers.add(found["id"])
                elif found.get("action") == RESULT and found.get("type") == PROGRESS and found.get("id") in transfers:
                    with self.lock:
                        self.bytes[name, found["id"]] = found["fields"][0]
                    self._tell(self.total)
        finished.set()

    def _tell(self, total):
        with self.lock:
            size, busy, done = sum(self.bytes.values()), list(self.busy), self.done
        parts = [f"{done} of {total}"]
        if size >= 100_000:
            parts.append(f"{size / 1e6:.1f} MB")
        if busy:
            parts.append(", ".join(busy[:2]) + (f" and {len(busy) - 2} more" if len(busy) > 2 else ""))
        self.report(SOURCES, done / max(1, total), " · ".join(parts))


def evaluate(tree, start, report, folder):
    """(exit code, Nix's plan or error as text, derivation of the system). `start(command, ...)`
    starts a process that can be cancelled."""
    known = cache.load("evaluation", folder=folder)[0]
    known = known if isinstance(known, dict) else {}
    reader = Reader(report, known.get("files") or FILES, known.get("packages") or PACKAGES)
    process = start(["nix", "build", f".#{SYSTEM_ATTR}", "--dry-run", "--json", "--no-link", "--no-update-lock-file",
                     "--log-format", "internal-json", "-v"], stdout=subprocess.PIPE, stderr=subprocess.PIPE, cwd=tree)
    # The result is one short line, so it can wait in the pipe.
    for line in process.stderr:
        reader.line(line.rstrip("\n"))
    output, code = process.stdout.read(), process.wait()
    process.stdout.close()
    process.stderr.close()
    text = "\n".join(reader.text)
    if code:
        return code, text, None
    cache.save("evaluation", {"files": reader.files, "packages": len(reader.asked)}, folder=folder)
    try:
        derivation = json.loads(output)[0]["drvPath"]
    except (ValueError, LookupError, TypeError):
        derivation = None
    return code, text, derivation


class Throttle:
    """Passes on ten reports a second, and every new step."""

    def __init__(self, emit):
        self.emit, self.step, self.last, self.lock = emit, None, 0.0, threading.Lock()

    def __call__(self, step, fraction, text):
        with self.lock:
            now = time.monotonic()
            if step == self.step and now - self.last < 0.1 and fraction < 1:
                return
            self.step, self.last = step, now
        self.emit("preparing", step=step, fraction=fraction, text=text)
