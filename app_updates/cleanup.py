"""What can be cleaned, how much it frees, and the cleaning itself."""

import contextlib
import json
import os
import re
import shutil
import sqlite3
import subprocess
import time
from collections import deque
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path

from . import generations, history
from .engine import DISMISSED, PKEXEC, PROFILE, REFUSED, ROOT_ENV, state_path
from .settings import SETTINGS

BIN = "/run/current-system/sw/bin"
KEEP_GENERATIONS = 5
DEV_CACHES = [
    ".npm", ".cargo/registry", ".cargo/git", ".bun/install/cache", ".cache/pip", ".cache/uv", ".cache/pypoetry",
    "go/pkg/mod", ".cache/go-build", ".gradle/caches", ".local/share/pnpm/store", ".cache/yarn", ".yarn/berry/cache",
]


class CleanError(Exception):
    pass


@dataclass
class Item:
    id: str
    title: str
    about: str
    warning: str  # what the user agrees to
    size: int | None = None  # bytes, None when it cannot be told beforehand
    detail: str = ""
    targets: list = field(default_factory=list)
    count: int = 0  # packages
    later: str = ""  # why it cannot be cleaned yet

    @property
    def empty(self):
        return not self.size and not self.targets and not self.later


def tree_size(folder):
    result = subprocess.run(["du", "-sx", "-B1", "--", str(folder)], capture_output=True, text=True)
    return int(result.stdout.split()[0]) if result.stdout else 0


DATABASE = Path("/nix/var/nix/db/db.sqlite")
# What a cleanup keeps: the roots, all they refer to, and the derivation each
# kept package was built from (Nix's keep-derivations).
UNUSED = """
WITH RECURSIVE live(id) AS (
  SELECT id FROM ValidPaths WHERE path IN (SELECT value FROM json_each(?))
  UNION SELECT reference FROM live JOIN Refs ON referrer = live.id
  UNION SELECT made.id FROM live JOIN ValidPaths kept ON kept.id = live.id JOIN ValidPaths made ON made.path = kept.deriver)
SELECT count(*), coalesce(sum(narSize), 0) FROM ValidPaths WHERE id NOT IN (SELECT id FROM live)
"""


def dead_size():
    """(paths, bytes) nothing uses any more. Shared files count twice, so the
    space really freed can be a little less."""
    try:
        return _count_unused()
    except (OSError, sqlite3.Error):  # e.g. a database of a newer Nix
        return _ask_unused()


def _count_unused(database=DATABASE):
    """Nix's own answer takes half a minute, its database less than a second."""
    roots = {path for _, path in generations.roots()}
    with contextlib.closing(sqlite3.connect(f"file:{database}?mode=ro", uri=True)) as store:
        count, size = store.execute(UNUSED, (json.dumps(sorted(roots)),)).fetchone()
    return count, size


def _ask_unused():
    # Asking for every size is quicker than asking for each, and does not stop
    # at leftovers that Nix no longer knows.
    with ThreadPoolExecutor() as pool:
        dead, known = pool.map(lambda command: subprocess.run(command, capture_output=True, text=True), (
            ["nix-store", "--gc", "--print-dead"],
            ["nix", "path-info", "--extra-experimental-features", "nix-command", "--all", "--json", "--json-format", "1"]))
    for result in (dead, known):
        if result.returncode:
            raise CleanError(result.stderr.strip()[-1500:] or "Nix could not list its packages")
    paths = [line for line in dead.stdout.splitlines() if line.startswith("/nix/store/")]
    known = json.loads(known.stdout)
    return len(paths), sum(known[path]["narSize"] for path in paths if known.get(path))


def old_generations(profile=PROFILE, running=Path("/run/current-system"), booted=Path("/run/booted-system")):
    """Numbers of system versions beyond the newest ones, never one in use."""
    links = generations.versions(profile)
    used = {path.resolve() for path in (profile, running, booted)}
    return [number for number in sorted(links)[:-KEEP_GENERATIONS] if links[number].resolve() not in used]


def versions_size(numbers):
    """Bytes that come free with these system versions, None when unknown."""
    try:
        return generations.measured().freed(numbers)[1]
    except (OSError, sqlite3.Error):
        return None


def folders(names, home):
    """Existing cache folders, never through a link to somewhere else."""
    found = [home / name for name in names]
    return [folder for folder in found if folder.is_dir() and not folder.is_symlink() and folder.resolve().is_relative_to(home.resolve())]


def _closure(path):
    result = subprocess.run(["nix-store", "--query", "--requisites", str(path)], capture_output=True, text=True)
    return set(result.stdout.split())


def lost_paths(old, new):
    """{store path: bytes} that one system needs and another does not."""
    lost = sorted(_closure(old) - _closure(new))
    if not lost:
        return {}
    known = subprocess.run(["nix", "path-info", "--extra-experimental-features", "nix-command", "--json", "--json-format", "1", "--stdin"],
                           input="\n".join(lost), capture_output=True, text=True)
    return {path: entry["narSize"] for path, entry in json.loads(known.stdout).items() if entry} if known.returncode == 0 else {}


def holding(paths, profile=PROFILE, running=Path("/run/current-system"), booted=Path("/run/booted-system")):
    """An Item that frees store paths: the system versions that still hold
    them. The second value says whether the running system does so too."""
    big = {path for path, size in paths.items() if size >= 1_000_000}
    links = generations.versions(profile)
    systems = {link.resolve() for link in links.values()} | {running.resolve(), booted.resolve()}
    with ThreadPoolExecutor(max_workers=6) as pool:
        holds = {system for system, closure in zip(systems, pool.map(_closure, systems)) if closure & big}
    used = {path.resolve() for path in (profile, running, booted)}
    numbers = [number for number, link in sorted(links.items()) if link.resolve() in holds - used]
    return Item("holding", "Space of the removed app", "", "", sum(paths.values()), "", numbers), bool(holds & used)


def removed_apps(events, profile=PROFILE):
    """An Item for the space of removed apps that older system versions still
    hold, or None. `old_generations` alone would keep the newest of those."""
    lost = {}
    taken_back = history.undone(events)
    for event in events:
        if event.kind == history.REMOVE and event.time not in taken_back and Path(event.before).exists() and Path(event.after).exists():
            lost |= lost_paths(event.before, event.after)
    if not lost:
        return None
    now = _closure(profile.resolve())
    lost = {path: size for path, size in lost.items() if path not in now and Path(path).exists()}
    if sum(lost.values()) < 1_000_000:
        return None
    item, running = holding(lost, profile)
    if not running and not item.targets:
        return None  # already among the unused packages
    item.title, item.about = "Removed apps", "Apps you removed; older system versions still contain them"
    item.warning = (f"This deletes the {len(item.targets)} older system versions that contain them, so you can no longer go back to those "
                    "or undo the removal, and every unused package.")
    item.detail = f"In {len(item.targets)} older versions" if item.targets else ""
    item.later = "After a restart" if running else ""
    return item


def leftovers(names, exact=(), home=None):
    """[(folder, bytes)] an app may have left in the home folder. Only folders
    that carry exactly its name; the user still picks."""
    home = home or Path.home()
    wanted = {key for name in names if len(key := _key(name)) > 2}
    found = {home / name for name in exact}
    for place in (".config", ".local/share", ".local/state", ".cache"):
        if (home / place).is_dir():
            found |= {entry for entry in (home / place).iterdir() if wanted & {_key(entry.name), *map(_key, entry.name.split("."))}}
    found |= {entry for entry in home.iterdir() if entry.name.startswith(".") and _key(entry.name) in wanted}
    return [(folder, tree_size(folder)) for folder in sorted(found)
            if folder.is_dir() and not folder.is_symlink() and folder.resolve().is_relative_to(home.resolve())]


def _key(text):
    return re.sub(r"[^a-z0-9]", "", text.lower())


def delete_folders(chosen, home=None, persist=SETTINGS.persistRoot):
    """Delete folders of the home folder, with the copy that survives a
    restart where the home folder is emptied at boot (`persistRoot`)."""
    home = home or Path.home()
    for folder in chosen:
        for path in (folder, *([Path(persist) / folder.relative_to("/")] if persist else [])):
            if path.is_dir() and not path.is_symlink():
                empty_folder(path)
                try:
                    path.rmdir()
                except OSError:
                    pass  # a mount of the persistent copy
    return None


def survey():
    """What can be cleaned."""
    home = Path.home()
    old = old_generations()
    nix = folders([".cache/nix"], home)
    own = [folder for folder in (state_path() / "downloads", state_path() / "nix", state_path() / "notes") if folder.is_dir()]
    dev = folders(DEV_CACHES, home)
    with ThreadPoolExecutor(max_workers=6) as pool:
        unused, removed = pool.submit(dead_size), pool.submit(removed_apps, history.load(state_path()))
        old_size = pool.submit(versions_size, old)
        sizes = dict(zip([*nix, *own, *dev], pool.map(tree_size, [*nix, *own, *dev])))
        (count, unused), removed, old_size = unused.result(), removed.result(), old_size.result()
    dev = {folder: sizes[folder] for folder in dev if sizes[folder] > 1_000_000}
    return [
        *([removed] if removed else []),
        Item("store", "Unused Nix packages", "Left over from updates and builds; no installed version uses them",
             "This deletes packages that no kept system version uses. Building something again may download them again.",
             unused, f"{count:,} packages", count=count),
        Item("generations", "Old system versions", f"Keeps the newest {KEEP_GENERATIONS} and the one that is running",
             f"This deletes {len(old)} old system versions, so you can no longer go back to them, and then the packages only they used.",
             old_size, f"{len(old)} old versions", old),
        Item("nix-cache", "Nix download cache", "Copies of sources and evaluation results",
             "The next rebuild is slower, because Nix downloads its sources again.", sum(sizes[folder] for folder in nix), "", nix),
        Item("dev", "Developer caches", "npm, Cargo, Bun, pip, uv, Go, Gradle, pnpm and Yarn",
             "Package managers download these again when a project needs them. Projects and installed tools are not touched.",
             sum(dev.values()), ", ".join(str(folder.relative_to(home)) for folder in dev), list(dev)),
        Item("own", "App Updates files", "Unfinished downloads and saved release notes",
             "Unfinished downloads start over the next time.", sum(sizes[folder] for folder in own), "", own),
    ]


def empty_folder(folder):
    for entry in folder.iterdir():
        if entry.is_dir() and not entry.is_symlink():
            # Go marks its module cache read-only.
            for path, _, _ in os.walk(entry):
                os.chmod(path, 0o700)
            shutil.rmtree(entry)
        else:
            entry.unlink()


class Job:
    """A running cleanup: how far it is, and a way to stop it."""

    def __init__(self, total=0):
        self.total, self.deleted, self.phase = total, 0, "password"
        self.before = shutil.disk_usage("/nix").free
        self.started = None  # when the first package was deleted
        self.stopped = False
        self.process = None

    @property
    def freed(self):
        return max(0, shutil.disk_usage("/nix").free - self.before)

    @property
    def seconds_left(self):
        if not self.started or not self.total or time.monotonic() - self.started < 5:
            return None
        return max(0, self.total - self.deleted) * (time.monotonic() - self.started) / self.deleted

    def read(self, line):
        if line.startswith("deleting '"):
            self.started = self.started or time.monotonic()
            self.deleted += 1
            self.phase = "deleting"
        elif self.phase != "deleting":
            self.phase = "searching"

    def stop(self):
        self.stopped = True
        if self.process:
            self.process.stdin.close()


# The command runs as root, out of this program's reach. Closing its input is
# what stops it; Nix can be interrupted between two packages.
STOPPABLE = """
exec 3<&0
stoppable() {
  "$@" </dev/null & task=$!
  { read -r _ <&3 || true; kill "$task" 2>/dev/null; } & watcher=$!
  code=0; wait "$task" || code=$?
  kill "$watcher" 2>/dev/null || true
  return "$code"
}
"""


def _privileged(job, script, *arguments):
    """Run a script as root. False when the password prompt was closed."""
    job.process = subprocess.Popen([PKEXEC, *ROOT_ENV, f"{BIN}/bash", "-c", "set -eu" + STOPPABLE + script, "clean", *arguments],
                                   stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True, errors="replace")
    last = deque(maxlen=20)
    with job.process:
        for line in job.process.stderr:
            job.read(line)
            last.append(line)
    code, text = job.process.wait(), "".join(last).strip()
    if code == DISMISSED:
        return False
    if job.stopped:
        return True
    if code == REFUSED:
        raise CleanError(f"Nothing was cleaned, because the password step failed: {text or 'no reason given'}")
    if code:
        raise CleanError(text or "the command failed")
    return True


COLLECT = """
stoppable "$1/nix-store" --gc
"""
# Boot entries are rewritten before anything is deleted from the store, so the
# menu never offers a version that is gone.
REMOVE_GENERATIONS = """
bin=$1; shift
"$bin/nix-env" --profile /nix/var/nix/profiles/system --delete-generations "$@"
/nix/var/nix/profiles/system/bin/switch-to-configuration boot
stoppable "$bin/nix-store" --gc
"""


def clean(item, job):
    """Clean one item. Returns the bytes freed, or None when not authorised."""
    if item.id == "store":
        done = _privileged(job, COLLECT, BIN)
    elif item.id == "versions":
        # Picked by hand, some time ago: one of them can be in use by now.
        free = {generation.number for generation in generations.listed() if generation.free}
        still = [number for number in item.targets if number in free]
        if not still:
            raise CleanError("These generations are in use or already gone. Nothing was deleted.")
        done = _privileged(job, REMOVE_GENERATIONS, BIN, *map(str, still))
    elif item.id in ("generations", "holding"):
        # Exactly the versions shown, as long as they are still unused.
        used = {path.resolve() for path in (PROFILE, Path("/run/current-system"), Path("/run/booted-system"))}
        free = old_generations() if item.id == "generations" else [number for number, link in generations.versions().items() if link.resolve() not in used]
        still = [number for number in item.targets if number in free]
        # The space of a removed app can be held by nothing but the store.
        done = _privileged(job, REMOVE_GENERATIONS, BIN, *map(str, still)) if still else item.id != "holding" or _privileged(job, COLLECT, BIN)
    else:
        job.phase = "folders"
        try:
            for folder in item.targets:
                empty_folder(folder)
        except OSError as error:
            raise CleanError(str(error)) from error
        done = True
    return job.freed if done else None
