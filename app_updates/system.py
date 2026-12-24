"""The full system update, to a commit of the configuration's branch on GitHub:
the newest one CI put in the cache (github.py), or one that a background job of
the user's downloaded already."""

import json
import re
import shutil
import subprocess
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path

from . import download, engine, github, history, nixcache, planning, sources
from .engine import PROFILE, SYSTEM_ATTR, Cancelled, UpdateError
from .settings import SETTINGS

# Such a job leaves two files here: `rev`, the commit, and `status`, lines of
# since=<seconds> and message=<text>.
PREFETCHED = Path((SETTINGS.system or {}).get("prefetched") or "/var/empty")
PULL = Path(__file__).with_name("pull.zsh")
CURRENT = Path("/run/current-system")


@dataclass
class SystemStatus:
    installed: str  # NixOS version
    installed_date: str
    rev: str | None  # commit ready to install, None when up to date
    since: float  # when it was prepared
    summary: str
    restart: bool  # the installed system waits for a restart


@dataclass
class SystemPlan:
    changes: list[str]
    next_boot: bool  # cannot be switched to while running
    restart: bool  # a new kernel; the running one stays until a restart
    diff: str


@dataclass
class Fetch:
    size: int  # bytes left to download
    builds: int  # packages to build here


def _git(repo, *command):
    return subprocess.run(["git", *command], cwd=repo, capture_output=True, text=True)


def _read(path):
    try:
        return path.read_text().strip()
    except OSError:
        return ""


def prefetched():
    return _read(PREFETCHED / "rev") or None


def status(repo, wanted=None):
    """`wanted`: the commit to install instead of the prefetched one."""
    version = _read(PROFILE / "nixos-version")
    date = re.search(r"\.(\d{4})(\d\d)(\d\d)\.(\w+)", version)
    state = dict(line.split("=", 1) for line in _read(PREFETCHED / "status").splitlines() if "=" in line)
    waiting = prefetched()
    rev = wanted or waiting
    if rev and _git(repo, "merge-base", "--is-ancestor", rev, "HEAD").returncode == 0:
        # Pulled by hand but not installed: the lock is ahead of the system.
        lock = json.loads((repo / "flake.lock").read_text())["nodes"]
        locked = lock[lock["root"]["inputs"]["nixpkgs"]]["locked"]["rev"]
        if not date or locked.startswith(date[4]):
            rev = None
    return SystemStatus(
        installed=version.split(".2")[0] or "unknown",
        installed_date="-".join(date.groups()[:3]) if date else "",
        rev=rev, since=float(state.get("since") or 0) if rev == waiting else 0,
        # The remark on local packages is about the prefetch, not the update.
        summary=(state.get("message") or "").split(" The working tree")[0].split(" Some local")[0] if rev == waiting else "",
        restart=(PROFILE / "kernel-modules").resolve() != Path("/run/booted-system/kernel-modules").resolve())


def nvidia_version(system):
    """Version of the NVIDIA module in a system, or None."""
    for file in (system / "kernel-modules/lib/modules").resolve().rglob("nvidia.ko*"):
        if file.suffix not in (".ko", ".xz", ".zst", ".gz"):
            continue  # such as the signature in nvidia.ko.cer
        found = subprocess.run(["modinfo", "-F", "version", str(file)], capture_output=True, text=True)
        if version := found.stdout.strip():
            return version
    return None


LONG_BUILD = 120  # seconds after which starting a package again is a waste


def must_wait(system):
    """Whether a system can only start with the next boot: NVIDIA's libraries
    only talk to a kernel module of their own version."""
    loaded = _read(Path("/sys/module/nvidia/version"))
    coming = nvidia_version(system) if loaded else None
    return bool(loaded and coming and loaded != coming)


class SystemUpdater(engine.Updater):
    """`agree(fetch)` is asked once the download size is known."""

    def __init__(self, *args, agree, rev=None, **kwargs):
        super().__init__(*args, **kwargs)
        self.rev = rev  # the commit to install; None for the prefetched one
        self.agree = agree
        self.at_work = {}  # {derivation: when its build started}
        self.cores_wait = False  # a new core limit waits for a long build
        self.report = planning.Throttle(lambda phase, **details: self.emit(phase, **details))
        self.derivation = None  # of the new system, once it is evaluated

    def pause(self):
        """Downloads wait where they are. Builds run in Nix's daemon and can
        only be stopped: finished packages stay, unfinished ones start over."""
        with self.changed:
            self.control.pause()
            if self._builds():
                self.interrupted = True
                self.process.terminate()

    def apply_cores(self, now=False):
        """As for apps, but a package that was built for long is finished
        first unless `now`: starting it again would throw that time away.
        Returns (its name, seconds so far) then."""
        with self.changed:
            self.cores_wait = False
            started = min(self.at_work.items(), key=lambda item: item[1], default=None)
            if not now and started and self._builds() and self.control.cores != self.build_cores:
                name, seconds = piece_name(started[0]), time.monotonic() - started[1]
                if seconds > LONG_BUILD:
                    self.cores_wait = True
                    return name, seconds
            return super().apply_cores()

    def _build(self, *args):
        while True:
            with self.changed:
                self.building, self.interrupted, self.cores_wait = True, False, False
                self.at_work.clear()
            if not self.control.paused:
                worked, log = super()._build(*args)
                with self.changed:
                    self.building = False
                    if worked or not self.interrupted:
                        return worked, log
            if self.control.paused:
                self.emit("paused")
                self.control.running.wait()
            self._check()
            self.emit("building", done=0, total=0)

    def _pull(self, repo, lock=None):
        """Bring `repo` to the commit, merging local edits
        (pull.zsh). Never interrupted halfway."""
        self._check()
        mine = engine.read_pins(repo)
        try:
            name = github.repo_name(self.repo)
        except sources.SourceError as error:
            raise UpdateError(str(error)) from None
        # HTTPS: an SSH address may wait for a security key.
        result = subprocess.run(["zsh", "-f", str(PULL), f"https://github.com/{name}.git", github.branch(), sources.SHARED,
                                 str(repo), str(lock or ""), self.rev or prefetched() or ""],
                                capture_output=True, text=True, stdin=subprocess.DEVNULL)
        self.log += (result.stdout + result.stderr).splitlines()
        if result.returncode:
            reason = result.stderr.strip().removeprefix("pull: ")
            raise UpdateError("The update could not be combined with your configuration; nothing was changed", reason)
        self._keep_apps(repo, mine)
        return result.stdout

    @staticmethod
    def _keep_apps(repo, mine):
        """Apps that have their own Update button stay at their version. One
        whose pin has new fields goes along: its package needs those."""
        sources.register(repo)
        now = engine.read_pins(repo)
        engine.write_pins(repo, {app: mine[app.id] for app in sources.APPS if not app.hidden and app.id in mine and app.id in now
                                 and now[app.id] != mine[app.id] and now[app.id].keys() == mine[app.id].keys()})

    def _plan_fetch(self, tree):
        try:
            wanted = planning.inputs(json.loads((tree / "flake.lock").read_text()))
        except (OSError, ValueError, LookupError):
            wanted = {}  # the evaluation says what is wrong
        planning.Sources(self.control, self.report).fetch(wanted)
        code, text, self.derivation = planning.evaluate(tree, self._start, self.report, self.state)
        self._check()
        if code:
            raise UpdateError("The new versions do not work with your configuration; nothing was changed", text[-4000:])
        return nixcache.parse_dry_run(text)

    def _target(self):
        """What to build: the evaluated system, so that the configuration is
        not read a second time, unless a cleanup removed it meanwhile."""
        if self.derivation and Path(self.derivation).exists():
            return (f"{self.derivation}^out",)
        return (SYSTEM_ATTR,)

    def _fetch(self, tree, ask):
        dry = self._plan_fetch(tree)
        mirror = nixcache.Mirror(self.state / "nix")
        self._require_space(dry.download + dry.unpacked)
        # Asked first: looking up thousands of packages takes a while.
        if ask and not self.agree(Fetch(max(0, dry.download - mirror.size()), dry.builds)):
            raise Cancelled
        archives = nixcache.locate(dry.paths, self.control, lambda done, total: self.report(
            planning.LOOKUP, done / max(1, total), f"{done:,} of {total:,} packages")) if dry.paths else []
        # Largest first keeps the lanes busy to the end.
        archives.sort(key=lambda archive: -archive.download.size)
        self.emit("board", items=[(archive.path, piece_name(archive.path), archive.download.size, False, archive.details) for archive in archives]
                  + [(path, piece_name(path), 0, True, {}) for path in dry.derivations])
        if archives:
            bad = mirror.fetch(archives, self.control, lambda state, done, total, speed, wait: self.emit(
                "downloading", app=None, state=state, done=done, total=total, speed=speed, wait=wait),
                lambda paths, fraction: self.emit("piece", paths=paths, fraction=fraction))
            self.emit("importing")
            # Nix gets the bad ones itself, once what they need is there.
            late = nixcache.after(archives, bad)
            apart = {archive.path for archive in [*bad, *late]}
            self._import(mirror, [archive for archive in archives if archive.path not in apart])
            if bad:
                self._run(["nix-store", "--realise", *(archive.path for archive in bad)])
                self._import(mirror, late)
        mirror.clear()

    def _import(self, mirror, archives):
        if archives and self._run(mirror.command(archives), stdin="\n".join(archive.path for archive in archives) + "\n"):
            # `nix build` fetches whatever is still missing.
            self.log.append("The downloaded files could not be imported.")

    def _build_progress(self):
        kinds, building, finished = {}, {}, 0

        def line(text):
            nonlocal finished
            if not text.startswith("@nix "):
                return False
            try:
                event = json.loads(text[5:])
            except ValueError:
                return True
            kind = event.get("action")
            if kind == "start":
                kinds[event["id"]] = event.get("type")
                if event.get("type") == 105:  # actBuild
                    building[event["id"]] = event["fields"][0]
                    self.at_work[event["fields"][0]] = time.monotonic()
                    self.emit("piece", paths=[event["fields"][0]], fraction=0)
            elif kind == "stop":
                kinds.pop(event["id"], None)
                if event["id"] in building:
                    path = building.pop(event["id"])
                    self.at_work.pop(path, None)
                    self.emit("piece", paths=[path], fraction=1)
            elif kind == "result" and event.get("type") == 105 and kinds.get(event["id"]) == 104:  # progress of actBuilds
                done, expected = event["fields"][:2]
                if expected:
                    self.emit("building", done=done, total=expected)
                if self.cores_wait and done > finished:
                    self.apply_cores(now=True)
                finished = done
            elif kind == "result" and event.get("type") == 101:  # a line of a build log
                self.log.append(event["fields"][0])
            elif kind == "msg" and event.get("level", 9) <= 1:
                self.log.append(re.sub(r"\x1b\[[0-9;]*m", "", event.get("msg", "")))
            return True

        return line

    def upgrade(self):
        """Install the system of the commit. Returns the installed SystemPlan."""
        lock = self._lock()
        work = Path(tempfile.mkdtemp(prefix="system-update-"))
        try:
            self._require_space()
            ask = True
            while True:
                self.report(planning.MERGE, 0, "")
                seen = self._fingerprint()
                tree = self._stage(work / "checkout")
                self._pull(tree)
                try:
                    self._fetch(tree, ask)
                except download.Stopped:
                    raise Cancelled from None
                except (download.DownloadError, OSError) as error:
                    raise UpdateError(f"The download failed: {error}") from error
                ask = False
                self.emit("building", done=0, total=0)
                worked, log = self._build(tree, work / "system", self._build_progress(), ["--log-format", "internal-json", "-v"], self._target())
                if not worked:
                    raise UpdateError("The update did not build; nothing was changed", log[-8000:])
                # Edits made meanwhile belong in the new system too.
                if self._fingerprint() == seen:
                    break

            system = (work / "system").resolve()
            current = PROFILE.resolve()
            next_boot = must_wait(system)
            restart = (system / "kernel-modules").resolve() != Path("/run/booted-system/kernel-modules").resolve()
            diff = self._diff(system)
            plan = SystemPlan(engine.other_changes(diff, []), next_boot, restart, diff)
            if system != current:
                if not self.confirm(plan):
                    raise Cancelled
                # Nothing below may see a checkout other than the one built.
                if self._fingerprint() != seen:
                    raise UpdateError("Your configuration changed while the question was open; nothing was installed. Start again")
                clean = self._install(system, next_boot)
                history.record(self.state, history.Event(history.SYSTEM, [], str(current), str(system)))
            else:
                clean = self.installing = True
            try:
                self._pull(self.repo, tree / "flake.lock")
            except UpdateError as error:
                raise UpdateError("Installed, but your configuration folder could not follow. "
                                  "A rebuild would go back to the old versions until it does", error.details) from error
            if not clean:
                raise engine.Unclean("Updated", self.log)
            return plan
        finally:
            shutil.rmtree(work, ignore_errors=True)
            lock.rmdir()


def piece_name(path):
    return re.sub(r"\.drv$", "", path[44:])


def age(since):
    days = int((time.time() - since) // 86400)
    return "today" if days < 1 else "yesterday" if days == 1 else f"{days} days ago"
