"""The installed system versions, and what deleting some of them frees.

Versions share most of their packages, so sizes cannot be added up: a package
comes free once the last version that needs it is gone. Every package therefore
gets the set of versions that reach it, as the bits of a number.
"""

import contextlib
import re
import sqlite3
import subprocess
import time
from collections import Counter, defaultdict
from dataclasses import dataclass
from pathlib import Path

from .engine import PROFILE

DATABASE = Path("/nix/var/nix/db/db.sqlite")
RUNNING, BOOTED = Path("/run/current-system"), Path("/run/booted-system")
KEPT = 1  # the bit of everything that is no system version


@dataclass
class Generation:
    number: int
    path: Path
    time: float
    system: str = ""  # "27.05, packages from 2026-12-01"
    kernel: str = ""
    running: bool = False
    next: bool = False  # the one that starts with the computer
    booted: bool = False

    @property
    def free(self):
        """Whether it may be deleted."""
        return not (self.running or self.next or self.booted)

    @property
    def state(self):
        if self.running and self.next:
            return "Running now"
        if self.next:
            return "After a restart"
        return "Running now" if self.running else "Until the restart" if self.booted else ""


@dataclass
class Usage:
    """{versions as bits: [packages, bytes]} of the whole store."""
    shares: dict
    bits: dict  # {number of a generation: its bit}
    whole: dict  # {number: bytes with everything it needs}

    def freed(self, numbers):
        """(packages, bytes) that only these versions hold."""
        chosen = sum(self.bits.get(number, 0) for number in set(numbers))
        found = [share for bits, share in self.shares.items() if bits and not bits & ~chosen]
        return sum(count for count, _ in found), sum(size for _, size in found)

    @property
    def unused(self):
        """(packages, bytes) nothing holds; a cleanup takes them along."""
        return tuple(self.shares.get(0, (0, 0)))


def versions(profile=PROFILE):
    """{number: link}"""
    return {int(found[1]): link for link in profile.parent.glob(f"{profile.name}-*-link")
            if (found := re.fullmatch(rf"{re.escape(profile.name)}-(\d+)-link", link.name))}


def listed(profile=PROFILE, running=RUNNING, booted=BOOTED):
    """The generations, newest first."""
    now, starts, first = running.resolve(), profile.resolve(), booted.resolve()
    current = Path(profile.parent, profile.readlink()) if profile.is_symlink() else profile
    links, found = versions(profile), []
    for number, link in sorted(links.items(), reverse=True):
        path = link.resolve()
        found.append(Generation(number, path, link.lstat().st_mtime, _system(path), _kernel(path), path == now, path == starts, path == first))
    # Two versions can be the same system; only the newest of those is it.
    for name, wanted in (("running", now), ("next", starts), ("booted", first)):
        same = [generation for generation in found if generation.path == wanted]
        main = next((generation for generation in same if links[generation.number] == current), same[0] if same else None)
        for generation in same:
            setattr(generation, name, generation is main)
    return found


def _system(path):
    try:
        text = (path / "nixos-version").read_text().strip()
    except OSError:
        return ""
    found = re.fullmatch(r"(\d+\.\d+)\.(\d{4})(\d\d)(\d\d)\..*", text)
    return f"NixOS {found[1]}, packages from {found[2]}-{found[3]}-{found[4]}" if found else f"NixOS {text}"


def _kernel(path):
    try:
        return next((path / "kernel-modules/lib/modules").iterdir()).name.split("-")[0]
    except (OSError, StopIteration):
        return ""


def roots(profile=PROFILE):
    """[(version number or None, store path)] of all that Nix keeps."""
    result = subprocess.run(["nix-store", "--gc", "--print-roots"], capture_output=True, text=True)
    own = re.compile(rf"{re.escape(str(profile))}-(\d+)-link")
    found = []
    for line in result.stdout.splitlines():
        place, arrow, target = line.rpartition(" -> ")
        if arrow and target.startswith("/nix/store/"):
            number = own.fullmatch(place.strip('"'))  # quoted by newer versions of Nix
            found.append((int(number[1]) if number else None, "/".join(target.split("/")[:4])))
    if result.returncode or not found:
        raise OSError("Nix could not list what is in use")  # never call everything unused
    return found


def usage(held, database=DATABASE):
    """Who holds which package. held: what `roots` found."""
    with contextlib.closing(sqlite3.connect(f"file:{database}?mode=ro", uri=True)) as store:
        sizes, ids, derivers = {}, {}, {}
        for key, path, size, deriver in store.execute("SELECT id, path, narSize, deriver FROM ValidPaths"):
            sizes[key], ids[path], derivers[key] = size or 0, key, deriver
        uses = defaultdict(list)
        for user, used in store.execute("SELECT referrer, reference FROM Refs WHERE referrer != reference"):
            uses[user].append(used)
    # Nix also keeps the derivation a kept package was built from.
    for key, deriver in derivers.items():
        if made := ids.get(deriver):
            uses[key].append(made)

    numbers = sorted({number for number, _ in held if number is not None})
    bits = {number: 2 << place for place, number in enumerate(numbers)}
    reach = dict.fromkeys(sizes, 0)
    for number, path in held:
        if path in ids:
            reach[ids[path]] |= KEPT if number is None else bits[number]
    # Users before what they use: then every package is passed on just once.
    waiting = Counter(used for targets in uses.values() for used in targets)
    ready = [key for key in sizes if not waiting[key]]
    while ready:
        key = ready.pop()
        for used in uses.get(key, ()):
            reach[used] |= reach[key]
            waiting[used] -= 1
            if not waiting[used]:
                ready.append(used)

    shares, whole = {}, dict.fromkeys(numbers, 0)
    for key, found in reach.items():
        share = shares.setdefault(found, [0, 0])
        share[0] += 1
        share[1] += sizes[key]
    for found, (_, size) in shares.items():
        for number in numbers:
            if found & bits[number]:
                whole[number] += size
    return Usage(shares, bits, whole)


_measured = {}


def measured(profile=PROFILE, database=DATABASE):
    """`usage` of the store as it is now; the last answer while nothing changed."""
    held = roots(profile)
    changed = [file.stat().st_mtime_ns if file.exists() else 0 for file in (database, Path(f"{database}-wal"))]
    key = (str(database), *changed, *sorted((number or 0, path) for number, path in held))
    if key not in _measured:
        found = usage(held, database)
        _measured.clear()
        _measured[key] = found
    return _measured[key]


def spans(numbers):
    """`1052–1087 and 1090`"""
    found = []
    for number in sorted(numbers):
        if found and number == found[-1][1] + 1:
            found[-1][1] = number
        else:
            found.append([number, number])
    texts = [str(first) if first == last else f"{first}–{last}" if last > first + 1 else f"{first}, {last}" for first, last in found]
    return " and ".join(filter(None, (", ".join(texts[:-1]), texts[-1]))) if texts else ""


def day(moment, now=None):
    """`Today, 18:18` or `15 Dec, 12:16`."""
    then, today = time.localtime(moment), time.localtime(now)
    past = [time.localtime(time.mktime((today.tm_year, today.tm_mon, today.tm_mday - back, 12, 0, 0, 0, 0, -1))) for back in (0, 1)]
    for name, date in zip(("Today", "Yesterday"), past):
        if (then.tm_year, then.tm_yday) == (date.tm_year, date.tm_yday):
            return time.strftime(f"{name}, %H:%M", then)
    return time.strftime("%-d %b, %H:%M" if then.tm_year == today.tm_year else "%-d %b %Y, %H:%M", then)
