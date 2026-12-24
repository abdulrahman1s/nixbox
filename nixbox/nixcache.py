"""Fetch store paths from the binary caches with our own downloader.

Nix cannot pause a download, continue a half-finished file later, or take a
speed limit from an ordinary user. So the compressed archives are downloaded
into a folder laid out like a binary cache, and `nix copy` imports them. The
daemon still checks every signature against its trusted keys.
"""

import base64
import bz2
import gzip
import hashlib
import http.client
import lzma
import netrc
import re
import shutil
import subprocess
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from compression import zstd
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path

from .download import BadFile, DownloadError, Fetcher, Meter, Stopped, matches, split_hash
from .sources import TIMEOUT, USER_AGENT, Download, _open, patiently

NIX32 = "0123456789abcdfghijklmnpqrsvwxyz"
UNITS = {"B": 1, "KiB": 1024, "MiB": 1024**2, "GiB": 1024**3, "TiB": 1024**4}
CONNECTIONS = 6
MAX_BAD = 20  # files; with more, something else is wrong
LOOKUPS = 32  # questions to the caches at the same time


@dataclass
class DryRun:
    builds: int
    paths: list[str]  # to fetch
    download: int  # bytes, as Nix estimates them
    unpacked: int
    derivations: list[str] = field(default_factory=list)  # to build


@dataclass
class Archive:
    path: str
    narinfo: str
    download: Download
    headers: dict

    def field(self, name):
        found = re.search(rf"^{name}: (.*)$", self.narinfo, re.M)
        return found[1] if found else ""

    @property
    def details(self):
        """For the board: where it comes from, its unpacked size and needs."""
        return {"host": urllib.parse.urlsplit(self.download.url).hostname, "unpacked": int(self.field("NarSize") or 0),
                "needs": [f"/nix/store/{name}" for name in self.field("References").split()]}

    @property
    def key(self):
        return self.path.split("/")[3][:32]


def genuine(file, archive):
    """Whether a file holds what the cache signed. That is the unpacked
    content: a cache may have packed it again and still name the old checksum
    of the packed file, which Nix does not look at either."""
    if matches(file, archive.download.hash):
        return True
    openers = {"zstd": zstd.open, "xz": lzma.open, "bzip2": bz2.open, "gzip": gzip.open, "none": open}
    try:
        algorithm, wanted = split_hash(sri_from_nix(archive.field("NarHash")))
        left, digest = int(archive.field("NarSize")), hashlib.new(algorithm)
        with openers[archive.field("Compression")](file, "rb") as unpacked:
            while left >= 0 and (data := unpacked.read(1024 * 1024)):
                left -= len(data)
                digest.update(data)
        return left == 0 and digest.digest() == wanted
    except (OSError, EOFError, ValueError, KeyError, lzma.LZMAError, zstd.ZstdError):
        return False


def after(archives, bad):
    """The archives that need one of the `bad` store paths, also indirectly."""
    if not bad:
        return []
    first = {archive.path for archive in bad}
    needs, late = {archive.path: set(archive.details["needs"]) - {archive.path} for archive in archives}, set(first)
    while found := {path for path, wanted in needs.items() if path not in late and wanted & late}:
        late |= found
    return [archive for archive in archives if archive.path in late - first]


def parse_dry_run(text):
    builds = re.search(r"th(?:is|ese)(?: (\d+))? derivations? will be built", text)
    fetch = re.search(r"th(?:is|ese)(?: \d+)? paths? will be fetched \(([\d.]+) (\w+) download, ([\d.]+) (\w+) unpacked\)", text)
    derivations = re.findall(r"^  (/nix/store/\S+\.drv)$", text, re.M)
    if not fetch:
        return DryRun(int(builds[1] or 1) if builds else 0, [], 0, 0, derivations)
    paths = re.findall(r"^  (/nix/store/\S+)$", text[fetch.end():], re.M)
    return DryRun(int(builds[1] or 1) if builds else 0, [path for path in paths if not path.endswith(".drv")],
                  int(float(fetch[1]) * UNITS[fetch[2]]), int(float(fetch[3]) * UNITS[fetch[4]]), derivations)


def sri_from_nix(value):
    """`sha256:<base 32 or 16>` as an SRI hash."""
    algorithm, _, digest = value.partition(":")
    if algorithm != "sha256":
        raise ValueError(value)
    if len(digest) == 64:
        raw = bytes.fromhex(digest)
    else:
        number = 0
        for character in digest:
            number = number * 32 + NIX32.index(character)
        raw = number.to_bytes(33, "little")[:32]
    return "sha256-" + base64.b64encode(raw).decode()


def _setting(name):
    result = subprocess.run(["nix", "config", "show", name], capture_output=True, text=True)
    return result.stdout.strip()


def caches():
    """[(address, headers)] in Nix's order."""
    try:
        logins = netrc.netrc(_setting("netrc-file"))
    except (OSError, netrc.NetrcParseError):
        logins = None
    found = []
    for address in _setting("substituters").split():
        address = address.split("?")[0].rstrip("/")
        if not address.startswith("https://"):
            continue
        login = logins and logins.hosts.get(urllib.parse.urlsplit(address).hostname)
        headers = {}
        if login:
            token = base64.b64encode(f"{login[0]}:{login[2]}".encode()).decode()
            headers["Authorization"] = f"Basic {token}"
        found.append((address, headers))
    return found


class Asker:
    """Small requests over connections that stay open: a large update asks
    for thousands of files, and most of the time goes into connecting."""

    def __init__(self):
        self.local, self.opened, self.proxied = threading.local(), [], bool(urllib.request.getproxies())

    def get(self, url, headers):
        place = urllib.parse.urlsplit(url)
        kept = self.local.__dict__.setdefault("kept", {})
        connection = kept.get(place.netloc)
        if self.proxied or place.scheme != "https":
            return self._plainly(url, headers)
        for fresh in (connection is None, True):
            if fresh:
                connection = kept[place.netloc] = http.client.HTTPSConnection(place.netloc, timeout=TIMEOUT)
                self.opened.append(connection)
            try:
                connection.request("GET", place.path, headers={"User-Agent": USER_AGENT, **headers})
                response = connection.getresponse()
                body = response.read()
                break
            except (OSError, http.client.HTTPException):
                connection.close()
                kept.pop(place.netloc, None)
                if fresh:  # a kept one may just have been closed by the server
                    raise
        if 300 <= response.status < 400:
            return self._plainly(url, headers)
        if response.status != 200:
            raise urllib.error.HTTPError(url, response.status, response.reason, response.headers, None)
        return body

    @staticmethod
    def _plainly(url, headers):
        with _open(url, headers=headers) as response:
            return response.read()

    def close(self):
        for connection in self.opened:
            connection.close()


def describe(path, sources, asker):
    """The Archive for a store path, or None when no cache answers for it."""
    key = path.split("/")[3][:32]
    for address, headers in sources:
        def read(url=f"{address}/{key}.narinfo", headers=headers):
            return asker.get(url, headers).decode()

        try:
            text = patiently(read)
            fields = dict(line.split(": ", 1) for line in text.splitlines() if ": " in line)
            if fields["StorePath"] != path or not re.fullmatch(r"[\w./+=-]+", fields["URL"]) or ".." in fields["URL"]:
                continue
            item = Download(f"{address}/{fields['URL']}", sri_from_nix(fields["FileHash"]), int(fields["FileSize"]))
            return Archive(path, text, item, headers)
        except (OSError, http.client.HTTPException, KeyError, ValueError):
            continue
    return None


def locate(paths, control, report=lambda done, total: None):
    """The Archives of the paths a cache has."""
    sources, asker, found = caches(), Asker(), []

    def one(path):
        control.check()
        return describe(path, sources, asker)

    try:
        with ThreadPoolExecutor(max_workers=LOOKUPS) as pool:
            for done, archive in enumerate(pool.map(one, paths), 1):
                found.append(archive)
                if done % 25 == 0 or done == len(paths):
                    report(done, len(paths))
    finally:
        asker.close()
    return [archive for archive in found if archive]


class Mirror:
    """A folder holding the archives, complete or partial."""

    def __init__(self, folder):
        self.folder = Path(folder)

    def file(self, archive):
        return self.folder / archive.download.url.split("/", 3)[3]

    def held(self, archives):
        """Bytes already here from an earlier run."""
        total = 0
        for archive in archives:
            try:
                total += min(self.file(archive).stat().st_size, archive.download.size)
            except OSError:
                pass
        return total

    def fetch(self, archives, control, report, on_file=lambda paths, fraction: None):
        """Download everything; report(state, done, total, speed, wait).
        on_file(store paths, fraction) follows every single archive.
        Returns the archives whose file is no good, for Nix to get itself."""
        paths = {}
        for archive in archives:
            paths.setdefault(self.file(archive), []).append(archive.path)
        # The same archive can serve several paths.
        files = {self.file(archive): archive for archive in archives}
        total = sum(archive.download.size for archive in files.values())
        done, states, waits, told = {}, {}, {}, {}
        meter, lock, last = Meter(), threading.Lock(), [0.0]
        failures, bad = [], []

        def tell(force=False):
            now = time.monotonic()
            if not force and now - last[0] < 0.25:
                return
            last[0] = now
            active = set(states.values())
            state = next((name for name in ("downloading", "paused", "reconnecting") if name in active), "downloading")
            report(state, sum(done.values()), total, meter.speed() if state == "downloading" else 0, max(waits.values(), default=0))

        def one(item):
            file, archive = item
            wanted = archive.download

            def progress(state, now, _size, _speed, wait):
                with lock:
                    if state == "downloading" and now > done.get(file, now):
                        meter.add(now - done[file])
                    done[file], states[file], waits[file] = now, state, wait
                    if time.monotonic() - told.get(file, 0) > 0.2:  # not for every few kilobytes
                        told[file] = time.monotonic()
                        on_file(paths[file], min(now / wanted.size, 0.99) if wanted.size else 0)
                    tell(force=state != "downloading")

            file.parent.mkdir(parents=True, exist_ok=True)
            if not (file.exists() and file.stat().st_size >= wanted.size and genuine(file, archive)):
                for last_try in (False, True):
                    Fetcher(control, progress, headers=archive.headers).fetch(wanted.url, file, wanted.size)
                    if genuine(file, archive):
                        break
                    file.unlink()
                    if last_try:
                        raise BadFile(f"{archive.path[44:]} does not match its checksum")
            finish(item)

        def finish(item):
            file, archive = item
            with lock:
                done[file] = archive.download.size
                states.pop(file, None)
                waits.pop(file, None)
                on_file(paths[file], 1)
                tell()

        def guarded(item):
            try:
                one(item)
            except Stopped:
                pass
            except BadFile as error:
                bad.append(item[0])
                finish(item)
                if len(bad) > MAX_BAD:
                    failures.append(error)
                    control.stop()
            except (DownloadError, OSError) as error:
                # One failure ends the rest; every partial file stays.
                failures.append(error)
                control.stop()

        with ThreadPoolExecutor(max_workers=CONNECTIONS) as pool:
            list(pool.map(guarded, files.items()))
        if failures:
            raise DownloadError(str(failures[0]))
        control.check()
        return [archive for archive in archives if self.file(archive) in bad]

    def command(self, archives):
        """The `nix copy` that imports the archives; paths go to its stdin."""
        (self.folder / "nix-cache-info").write_text("StoreDir: /nix/store\n")
        for archive in archives:
            url = str(self.file(archive).relative_to(self.folder))
            text = re.sub(r"^URL: .*$", lambda _match: f"URL: {url}", archive.narinfo, flags=re.M)
            (self.folder / f"{archive.key}.narinfo").write_text(text)
        return ["nix", "copy", "--no-recursive", "--stdin", "--from", f"file://{self.folder}"]

    def size(self):
        """Bytes of an earlier run, whole and partial."""
        return sum(file.stat().st_size for file in self.folder.rglob("*") if file.is_file())

    def clear(self):
        shutil.rmtree(self.folder, ignore_errors=True)
