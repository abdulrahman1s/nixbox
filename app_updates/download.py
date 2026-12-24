"""Resumable downloads for connections that are slow, capped or drop out.

A partial file is kept until it is complete and matches its checksum, so
pausing, cancelling, losing the connection or rebooting never starts it over.
"""

import base64
import hashlib
import http.client
import re
import subprocess
import threading
import time
import urllib.error
from collections import deque
from pathlib import Path

from .sources import _open

CHUNK = 64 * 1024
# Consecutive attempts that brought no data before giving up, about 5 minutes.
MAX_ATTEMPTS = 12
MAX_WAIT = 30


class DownloadError(Exception):
    pass


class Stopped(Exception):
    pass


class BadFile(DownloadError):
    """The server works, but not for this file."""


class Control:
    """Pause, cancel and limits, which can all change while an update runs.

    Downloads that run side by side each have a `child`: it pauses and stops on
    its own, while the speed limit and the number of slots are shared."""

    def __init__(self, limit=0, cores=0, parent=None):
        self.parent, self.children = parent, []
        self.slots, self.holding = parent.slots if parent else None, False
        self.cores = cores  # for each build step, 0 for all; see Updater.apply_cores
        self.limit = limit  # bytes per second over all connections, 0 for none
        self._next = 0.0
        self._lock = threading.Lock()
        self.stopped = threading.Event()
        self.running = threading.Event()
        self.running.set()

    def child(self):
        made = Control(parent=self)
        self.children.append(made)
        if self.stopped.is_set():
            made.stop()
        return made

    def enter(self, on_wait=lambda: None):
        """Take one of the slots, when their number is limited."""
        if self.slots and not self.holding:
            self.slots.take(self, on_wait)
            self.holding = True

    def leave(self):
        if self.holding:
            self.holding = False
            self.slots.give()

    @property
    def paused(self):
        return not self.running.is_set()

    def pause(self):
        self.running.clear()

    def resume(self):
        self.running.set()

    def stop(self):
        self.stopped.set()
        self.running.set()
        for child in self.children:
            child.stop()

    def check(self):
        if self.stopped.is_set():
            raise Stopped

    def chunk(self):
        """How much to read at once: small when slow, so progress stays smooth."""
        if self.parent:
            return self.parent.chunk()
        return max(1024, min(CHUNK, self.limit // 8)) if self.limit else CHUNK

    def throttle(self, size, stopped=None):
        """Wait until `size` more bytes fit the limit."""
        if self.parent:
            return self.parent.throttle(size, self.stopped)
        limit = self.limit
        if not limit:
            return
        with self._lock:
            now = time.monotonic()
            start = max(now, self._next)
            self._next = start + size / limit
        if start > now:
            (stopped or self.stopped).wait(start - now)


class Slots:
    """A number of places, given out in the order they were asked for."""

    def __init__(self, count):
        self.free, self.waiting = count, deque()
        self.changed = threading.Condition()

    def take(self, control, on_wait):
        with self.changed:
            self.waiting.append(control)
            try:
                if self.waiting[0] is not control or not self.free:
                    on_wait()
                while self.waiting[0] is not control or not self.free:
                    control.check()
                    self.changed.wait(0.2)
                control.check()
                self.free -= 1
            finally:
                self.waiting.remove(control)
                self.changed.notify_all()

    def give(self):
        with self.changed:
            self.free += 1
            self.changed.notify_all()


class Meter:
    """Speed over the last few seconds."""

    def __init__(self, window=4.0, clock=time.monotonic):
        self.window, self.clock = window, clock
        self.samples = deque()

    def add(self, size):
        self.samples.append((self.clock(), size))

    def speed(self):
        now = self.clock()
        while self.samples and now - self.samples[0][0] > self.window:
            self.samples.popleft()
        if not self.samples:
            return 0.0
        return sum(size for _, size in self.samples) / max(now - self.samples[0][0], 0.5)


def split_hash(sri):
    algorithm, _, digest = sri.partition("-")
    return algorithm, base64.b64decode(digest)


def matches(path, sri):
    algorithm, digest = split_hash(sri)
    with open(path, "rb") as file:
        return hashlib.file_digest(file, algorithm).digest() == digest


def store_path(download):
    """Where fetchurl keeps this file, whether or not it exists yet."""
    algorithm, digest = split_hash(download.hash)
    result = subprocess.run(["nix-store", "--print-fixed-path", algorithm, digest.hex(), download.name],
                            capture_output=True, text=True)
    if result.returncode:
        raise DownloadError(result.stderr.strip())
    return Path(result.stdout.strip())


def add_to_store(file, download):
    algorithm, _ = split_hash(download.hash)
    result = subprocess.run(["nix-store", "--add-fixed", algorithm, str(file)], capture_output=True, text=True)
    if result.returncode:
        raise DownloadError(f"Nix did not accept the file: {result.stderr.strip()[-300:]}")
    return Path(result.stdout.strip())


class Fetcher:
    """Downloads one file. `report(state, done, total, speed, wait)` is called
    about four times a second; state is downloading, paused or reconnecting."""

    def __init__(self, control, report, wait_unit=1.0, headers=None):
        self.control, self.report = control, report
        self.wait_unit, self.headers = wait_unit, headers or {}
        self.meter = Meter()
        self.last_report = 0.0

    def _tell(self, state, done, total, wait=0, force=False):
        now = time.monotonic()
        if force or now - self.last_report >= 0.25:
            self.last_report = now
            self.report(state, done, total, self.meter.speed() if state == "downloading" else 0, wait)

    def fetch(self, url, target, size=None):
        """Bring `target` to completion, continuing whatever it holds."""
        attempts = 0
        while True:
            done = target.stat().st_size if target.exists() else 0
            self._wait_while_paused(done, size)
            if size and done > size:
                target.unlink()  # not this file
                continue
            if size and done == size:
                return
            try:
                complete, size = self._attempt(url, target, done, size)
                if complete:
                    return
                error = "the connection was closed"
            except urllib.error.HTTPError as failure:
                if failure.code == 416 and done:
                    if size is None:
                        return  # nothing left to send; the checksum decides
                    target.unlink()
                    continue
                if failure.code < 500 and failure.code not in (408, 429):
                    raise BadFile(f"the server answered {failure.code}") from failure
                error = f"the server answered {failure.code}"
            except (OSError, http.client.HTTPException) as failure:
                if isinstance(failure, OSError) and failure.filename:
                    raise DownloadError(f"cannot write the download: {failure}") from failure
                error = str(getattr(failure, "reason", "") or failure) or "the connection was lost"

            progressed = target.exists() and target.stat().st_size > done
            if self.control.paused or self.control.stopped.is_set():
                continue
            attempts = 1 if progressed else attempts + 1
            if attempts >= MAX_ATTEMPTS:
                raise DownloadError(f"{error}. The part already downloaded is kept; try again later")
            self._back_off(attempts, target, size)

    def _attempt(self, url, target, done, size):
        with _open(url, headers={**self.headers, **({"Range": f"bytes={done}-"} if done else {})}) as response:
            if done and response.status != 206:
                done = 0  # this server cannot continue a file
            length = response.headers.get("Content-Length")
            if length:
                size = done + int(length)  # it knows better than any list
            with open(target, "ab" if done else "wb") as output:
                self._tell("downloading", done, size, force=True)
                while True:
                    self.control.check()
                    if self.control.paused:
                        return False, size
                    chunk = self.control.chunk()
                    self.control.throttle(chunk)
                    data = response.read(chunk)
                    if not data:
                        break
                    output.write(data)
                    done += len(data)
                    self.meter.add(len(data))
                    self._tell("downloading", done, size)
        # A dropped connection can look like a normal end of file.
        return (size is None or done >= size), size

    def _wait_while_paused(self, done, size):
        self.control.check()
        while self.control.paused:
            self._tell("paused", done, size, force=True)
            self.control.leave()  # another download can go on meanwhile
            self.control.running.wait()
            self.control.check()
            self.control.enter(lambda: self._tell("waiting", done, size, force=True))

    def _back_off(self, attempt, target, size):
        wait = min(MAX_WAIT, 2 ** (attempt - 1))
        done = target.stat().st_size if target.exists() else 0
        for left in range(wait, 0, -1):
            self.control.check()
            if self.control.paused:
                return
            self._tell("reconnecting", done, size, wait=left, force=True)
            self.control.stopped.wait(self.wait_unit)


def partial_path(folder, app_id, download):
    """The partial file; named by checksum, so another release never mixes in."""
    key = re.sub(r"[^A-Za-z0-9]", "", download.hash)[-16:]
    return Path(folder) / app_id / key / download.name


def fetch_to_store(download, app_id, folder, control, report):
    """Download into the Nix store under the path fetchurl expects."""
    if store_path(download).exists():
        return
    target = partial_path(folder, app_id, download)
    # Partial files of releases that have since been replaced.
    if target.parent.parent.is_dir():
        for old in target.parent.parent.iterdir():
            if old != target.parent:
                _remove(old)
    target.parent.mkdir(parents=True, exist_ok=True)
    for last_try in (False, True):
        Fetcher(control, report).fetch(download.url, target, download.size)
        if matches(target, download.hash):
            break
        target.unlink()
        if last_try:
            raise DownloadError("the file does not match its official checksum")
    add_to_store(target, download)
    _remove(target.parent)


def partial_size(download, app_id, folder):
    try:
        return partial_path(folder, app_id, download).stat().st_size
    except OSError:
        return 0


def _remove(folder):
    for file in folder.iterdir():
        file.unlink()
    folder.rmdir()
