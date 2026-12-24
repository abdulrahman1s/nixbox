"""Check, download, build and install new releases of pinned apps.

Every update is prepared in a copy of the checkout. The checkout itself changes
only once the new system is installed, so an update can be cancelled at any
point before that, and `rebuild` keeps building the current versions meanwhile.

An app update changes only the app's entry in the versions file; nixpkgs and
flake.lock stay as they are. A system update (system.py) moves those.
"""

import hashlib
import json
import os
import re
import shutil
import subprocess
import tempfile
import threading
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path

from . import ai, download, history, sources
from .settings import SETTINGS
from .sources import APPS, PIN_FILES, SourceError, is_newer

PARALLEL = 3  # downloads at the same time
PROFILE = Path("/nix/var/nix/profiles/system")
# Only these copies may become root. A launcher's PATH can lead to the plain
# pkexec in the system profile, which fails without asking anything.
PKEXEC, SUDO = "/run/wrappers/bin/pkexec", "/run/wrappers/bin/sudo"
# pkexec starts programs with a PATH that is empty on NixOS; nixos-rebuild looks
# up systemd-run and others there.
ROOT_ENV = ("/run/current-system/sw/bin/env", "PATH=/run/wrappers/bin:/run/current-system/sw/bin")
DISMISSED, REFUSED = 126, 127  # pkexec: prompt closed; not allowed, or no prompt
INSTALLED = "etc/nixbox/installed.json"
CONFIGURATION = f'nixosConfigurations."{SETTINGS.configuration}"'
SYSTEM_ATTR = f"{CONFIGURATION}.config.system.build.toplevel"
GIB = 1024**3
# Free space to begin with and to stop a build at, as `df` counts it and as
# Btrfs guarantees it.
START_FREE, START_BTRFS = 35 * GIB, 20 * GIB
STOP_FREE, STOP_BTRFS = 20 * GIB, 8 * GIB
BOOT_FREE = GIB // 4


class UpdateError(Exception):
    def __init__(self, message, details=""):
        super().__init__(message)
        self.details = details


class Unclean(UpdateError):
    """Installed all the same, but services failed to restart."""

    def __init__(self, done, log):
        found = re.findall(r"the following units failed: (.*)", "\n".join(log))
        names = [name.strip().removesuffix(".service") for name in (found[-1].split(",") if found else [])]
        failed = f"These services did not start again: {', '.join(names)}" if names else "Some services did not start again cleanly"
        super().__init__(f"{done}. {failed}. Restarting the computer usually fixes that.", "\n".join(log[-60:]))


class Cancelled(Exception):
    pass


@dataclass
class Status:
    app: sources.App
    installed: str | None
    latest: str | None = None
    size: int | None = None
    error: str | None = None

    @property
    def outdated(self):
        return bool(self.latest) and is_newer(self.latest, self.installed)


def btrfs_free():
    """The space Btrfs guarantees, or None on another file system."""
    try:
        result = subprocess.run(["btrfs", "filesystem", "usage", "-b", "/"], capture_output=True, text=True)
    except OSError:
        return None
    found = re.search(r"Free \(estimated\):.*\(min: (\d+)\)", result.stdout)
    return int(found[1]) if found else None


def short_of_space(free, btrfs):
    guaranteed = btrfs_free()
    return shutil.disk_usage("/nix").free < free or (guaranteed is not None and guaranteed < btrfs)


@dataclass
class Plan:
    """What installing the finished build changes, for the user to confirm."""

    updates: list  # (app, old version, new version)
    failed: list  # apps left out because they did not build
    other_changes: list[str]  # package changes that are not these updates
    pending_edits: bool  # the checkout already differed from the system
    next_boot: bool
    diff: str
    skipped: list[str] = field(default_factory=list)  # why other apps were left out


def repo_path():
    return Path(os.environ.get("NIXBOX_REPO") or SETTINGS.flake).expanduser()


def state_path():
    """Partial downloads, settings and history."""
    return Path(os.environ.get("XDG_STATE_HOME") or Path.home() / ".local/state") / "nixbox"


def load_settings():
    try:
        saved = json.loads((state_path() / "settings.json").read_text())
        return saved if isinstance(saved, dict) else {}
    except (OSError, ValueError):
        return {}


def save_settings(**changes):
    folder = state_path()
    folder.mkdir(parents=True, exist_ok=True)
    temporary = folder / "settings.json.new"
    temporary.write_text(json.dumps({**load_settings(), **changes}) + "\n")
    temporary.replace(folder / "settings.json")


def load_limits():
    """Saved (download bytes per second, build cores); 0 means no limit."""
    try:
        saved = load_settings()
        return max(0, int(saved.get("limit", 0))), min(max(0, int(saved.get("cores", 0))), os.cpu_count() or 1)
    except (ValueError, TypeError):
        return 0, 0


def save_limits(limit, cores):
    save_settings(limit=int(limit), cores=int(cores))


def load_choice(*asked):
    """Which assistant, model and effort to use."""
    saved = load_settings().get("ai")
    return ai.choice(saved if isinstance(saved, dict) else {}, *asked)


def save_choice(chosen):
    saved = load_settings().get("ai")
    save_settings(ai=ai.remember(saved if isinstance(saved, dict) else {}, chosen))


def read_pins(repo):
    pins = {}
    for file in PIN_FILES:
        pins.update(json.loads((repo / file).read_text()))
    return pins


def write_pins(repo, changes):
    """Set {app: pin} in the versions files, leaving every other entry alone.
    An app without a pin (None) is taken out."""
    for file in PIN_FILES:
        mine = {app.id: pin for app, pin in changes.items() if app.file == file}
        if not mine:
            continue
        path = repo / file
        content = json.loads(path.read_text())
        content = {name: pin for name, pin in {**content, **mine}.items() if pin is not None}
        handle, temporary = tempfile.mkstemp(dir=path.parent, prefix=".versions.json.")
        try:
            with os.fdopen(handle, "w") as output:
                output.write(json.dumps(content, indent=2, ensure_ascii=False) + "\n")
            shutil.copymode(path, temporary)
            os.replace(temporary, path)
        except BaseException:
            Path(temporary).unlink(missing_ok=True)
            raise


def installed_versions(repo, profile=PROFILE):
    """Versions in the installed system; the pins for one built before it
    recorded them."""
    pins = {app: pin["version"] for app, pin in read_pins(repo).items()}
    try:
        return {**pins, **json.loads((profile / INSTALLED).read_text())}
    except (OSError, ValueError):
        return pins


def is_present(app, names):
    """Whether one of these store names is the app; a pin can outlive it."""
    return app.indirect or app.unpinned or any(re.match(re.escape(app.pname) + r"-v?\d", name) for name in names)


def check(repo, sizes=True):
    """The state of every installed app, updates first."""
    sources.register(repo)
    installed = installed_versions(repo)
    closure = subprocess.run(["nix-store", "--query", "--requisites", str(PROFILE)], capture_output=True, text=True).stdout
    names = [path.rsplit("/", 1)[-1][33:] for path in closure.split()]
    apps = [app for app in APPS if not app.hidden and app.id in installed and (not names or is_present(app, names))]

    def one(app):
        status = Status(app, installed[app.id])
        if app.unpinned:
            return status
        try:
            status.latest = app.latest()
            if sizes and status.outdated:
                status.size = sources.remote_size(app.url(status.latest))
        except (SourceError, OSError, KeyError, subprocess.TimeoutExpired) as error:
            status.error = str(error) if isinstance(error, SourceError) else "the release check failed"
        return status

    with ThreadPoolExecutor(max_workers=8) as pool:
        found = list(pool.map(one, apps))
    return in_order(found)


def remember(found):
    """Keep what a check found for the next start (cache.py)."""
    from . import cache
    known = cache.load("apps")[0] or {}
    known.update({status.app.id: [status.latest, status.size] for status in found if status.latest})
    cache.save("apps", {status.app.id: known[status.app.id] for status in found if status.app.id in known})


def remembered(repo):
    """(statuses, when they were checked) of the last check, with the versions
    that are installed now; ([], 0) when there is none."""
    from . import cache
    known, when = cache.load("apps")
    try:
        sources.register(repo)
        installed = installed_versions(repo)
        found = [Status(app, installed[app.id], *((known[app.id][0], known[app.id][1]) if app.id in known else ()))
                 for app in APPS if known and (app.id in known or app.unpinned) and app.id in installed and not app.hidden]
        return (in_order(found), when) if found else ([], 0)
    except (OSError, ValueError, LookupError, TypeError):
        return [], 0


def in_order(found):
    """Updates first."""
    return sorted(found, key=lambda status: (not status.outdated, status.app.name.casefold()))


def by_category(found):
    """[(category, its statuses)], without the empty ones."""
    groups = ((name, [status for status in found if status.app.category == name]) for name in sources.CATEGORIES)
    return [(name, group) for name, group in groups if group]


def failed_derivations(log):
    return re.findall(r"/nix/store/[a-z0-9]{32}-([^'\s]+)\.drv", "\n".join(
        line for line in log.splitlines() if re.search(r"error:|Cannot build|build of|builder for", line)))


def blame(apps, log):
    """The apps whose own derivation failed, by name."""
    names = failed_derivations(log)
    return [app for app in apps if any(re.match(re.escape(app.pname) + r"(-\d|-sandboxed|$)", name) for name in names)]


def other_changes(diff, apps):
    changes = []
    for line in diff.splitlines():
        match = re.match(r"\[([UDCAR])[^\]]*\]\s+#\d+\s+(\S+)\s+(.*)", line)
        if not match or match[2].startswith("unit-"):
            continue
        if re.fullmatch(r"<none>( x\d+)? -> <none>( x\d+)?", match[3].strip()):
            continue  # a different number of generated files
        if any(match[2] == app.pname or match[2].startswith(f"{app.pname}-") for app in apps):
            continue
        verb = {"A": "added", "R": "removed"}.get(match[1])
        changes.append(f"{match[2]}: {verb}" if verb else f"{match[2]}: {match[3]}")
    return changes


@dataclass
class Job:
    """One app of a running update."""
    control: download.Control
    state: str = "active"  # then ready, failed or cancelled
    release: sources.Release | None = None
    error: str = ""


class Updater:
    """Runs one update. `emit(phase, **details)` reports progress and
    `confirm(plan)` decides whether the finished build is installed."""

    def __init__(self, repo, emit, confirm, privileged=(SUDO,), control=None, state=None):
        self.repo = repo
        self.emit = emit
        self.confirm = confirm
        self.privileged = list(privileged)
        self.process = None
        self.control = control or download.Control()
        self.state = state or state_path()
        self.installing = False
        self.log = []
        self.jobs, self.changed = {}, threading.Condition(threading.RLock())
        self.open = self.building = False  # can apps join; can they still leave
        self.interrupted = False  # a build that was stopped to start again
        self.build_cores = 0  # what the last build was started with

    def cancel(self):
        """Stop before installation; an installation is never interrupted."""
        if self.installing:
            return False
        self.control.stop()
        process = self.process
        if process and process.poll() is None:
            process.terminate()
        return True

    def apply_cores(self, _now=False):
        """Let a running build follow a changed core limit. Nix only takes it
        at the start, so the build starts again; finished packages stay.
        True when it did, None when there is nothing to change."""
        with self.changed:
            if not self._builds() or self.control.cores == self.build_cores:
                return None
            self.interrupted = True
            self.process.terminate()
            return True

    def _builds(self):
        return self.building and self.process and self.process.poll() is None

    def _start(self, command, **options):
        self._check()
        self.process = process = subprocess.Popen(command, text=True, errors="replace", **options)
        if self.control.stopped.is_set() and not self.installing:
            process.terminate()
        return process

    def _check(self):
        if self.control.stopped.is_set() and not self.installing:
            raise Cancelled

    def _run(self, command, cwd=None, on_line=None, stdin=None):
        """Run a command, collecting its stderr; returns the exit code."""
        with tempfile.TemporaryFile("w+") as given:
            if stdin:
                given.write(stdin)
                given.seek(0)
            process = self._start(command, stdin=given if stdin else None, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, cwd=cwd)
            for line in process.stderr:
                line = line.rstrip("\n")
                if not (on_line and on_line(line)):
                    self.log.append(line)
                    self.emit("log", line=line)
            code = process.wait()
        self._check()
        return code

    def _query(self, command, cwd, message):
        """Run a command for its (stdout, stderr)."""
        process = self._start(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, cwd=cwd)
        output, errors = process.communicate()
        self._check()
        if process.returncode:
            raise UpdateError(message, errors[-4000:])
        return output.strip(), errors

    def _lock(self):
        path = Path(os.environ.get("XDG_RUNTIME_DIR") or "/tmp") / f"nixos-smart-update-{os.getuid()}.lock"
        try:
            path.mkdir()
        except FileExistsError:
            raise UpdateError("Another update is already running", f"If none is, remove {path}") from None
        return path

    # ── The copy of the checkout ─────────────────────────────

    def _fingerprint(self):
        """Changes whenever what a rebuild of the checkout would see changes."""
        digest = hashlib.sha256()
        for command in (["rev-parse", "HEAD"], ["ls-files", "-z"], ["diff", "HEAD", "--binary"]):
            digest.update(subprocess.run(["git", *command], cwd=self.repo, capture_output=True, check=True).stdout)
        return digest.hexdigest()

    def _stage(self, target):
        """Copy the checkout as Nix sees it: tracked files, with their edits."""
        def git(*command, cwd=self.repo):
            return subprocess.run(["git", *command], cwd=cwd, capture_output=True, check=True).stdout

        if target.exists():
            shutil.rmtree(target)
        git("clone", "--quiet", "--shared", "--no-checkout", str(self.repo), str(target))
        shutil.copy(self.repo / os.fsdecode(git("rev-parse", "--git-path", "index").strip()), target / ".git/index")
        for name in filter(None, os.fsdecode(git("ls-files", "-z")).split("\0")):
            source, copy = self.repo / name, target / name
            if source.is_symlink() or source.is_file():
                copy.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(source, copy, follow_symlinks=False)
        return target

    # ── Building and installing ──────────────────────────────

    def _require_space(self, extra=0):
        if short_of_space(START_FREE + extra, START_BTRFS):
            raise UpdateError("There is not enough free space to update safely. Free some on the Clean Up page")

    def _build(self, tree, link, on_line=None, options=(), attributes=(SYSTEM_ATTR,)):
        """Build the system, or other attributes or derivations, in `tree`;
        returns (worked, log)."""
        mark, full, finished = len(self.log), threading.Event(), threading.Event()

        def watch():
            while not finished.wait(2):
                if short_of_space(STOP_FREE, STOP_BTRFS):
                    full.set()
                    if self.process and self.process.poll() is None:
                        self.process.terminate()
                    return

        watcher = threading.Thread(target=watch, daemon=True)
        watcher.start()
        self.build_cores = cores = self.control.cores
        try:
            code = self._run(["nix", "build", *(name if name.startswith("/") else f".#{name}" for name in attributes), "--out-link", str(link), "--no-update-lock-file",
                              "--keep-going", *(["--cores", str(cores)] if cores else []),
                              *(options or ["--print-build-logs"])], cwd=tree, on_line=on_line)
        finally:
            finished.set()
        if full.is_set():
            raise UpdateError("The build was stopped because the disk was filling up; nothing was changed")
        return code == 0, "\n".join(self.log[mark:])

    def _evaluate(self, tree):
        return self._query(["nix", "eval", "--raw", f".#{SYSTEM_ATTR}.outPath", "--no-update-lock-file"], tree,
                           "Your configuration has an error; fix it before updating")[0]

    @staticmethod
    def _diff(system):
        return subprocess.run(["nvd", "--color", "never", "diff", str(PROFILE.resolve()), str(system)],
                              capture_output=True, text=True).stdout

    @staticmethod
    def _next_boot(system, modules=False):
        """Whether the build must wait for a restart. A small change must
        never carry a system upgrade along. `modules`: it updates a kernel
        module, which waits for one."""
        current = PROFILE.resolve()
        changed = [part for part in ("kernel", "kernel-modules") if (system / part).resolve() != (current / part).resolve()]
        if modules and changed == ["kernel-modules"]:
            return True
        if changed:
            raise UpdateError("Your configuration already holds a newer system that is not installed; run the system update first")
        # Installed for the next boot already, e.g. a new NVIDIA driver.
        return (current / "kernel-modules").resolve() != Path("/run/current-system/kernel-modules").resolve()

    def _install(self, system, next_boot):
        """Activate the finished build. Raises unless it became the system."""
        if shutil.disk_usage("/boot").free < BOOT_FREE:
            raise UpdateError("/boot is almost full; remove old system versions first")
        self._check()
        self.installing = True
        self.emit("installing")
        code = self._run([*self.privileged, *ROOT_ENV, "/run/current-system/sw/bin/nixos-rebuild",
                          "boot" if next_boot else "switch", "--no-reexec", "--store-path", str(system)])
        # The profile moves before services restart: past that point the new
        # system is installed even when a service failed.
        if PROFILE.resolve() != system:
            if self.privileged[0] == PKEXEC and code == DISMISSED:
                raise Cancelled
            raise UpdateError("The update could not be installed; nothing was changed", "\n".join(self.log[-60:]))
        return code == 0

    # ── Apps ─────────────────────────────────────────────────

    def add(self, app):
        """Let one more app join. False once the downloads are over."""
        with self.changed:
            job = self.jobs.get(app)
            if not self.open or (job and job.state in ("active", "ready")):
                return False
            self.jobs[app] = job = Job(self.control.child())
        threading.Thread(target=self._fetch, args=(app, job)).start()
        return True

    def cancel_app(self, app):
        """Take one app out. False when it is too late for that."""
        with self.changed:
            job = self.jobs.get(app)
            if not job or job.state not in ("active", "ready"):
                return True
            others = any(other.state in ("active", "ready") for name, other in self.jobs.items() if name is not app)
            if not self.open and not others:
                return self.cancel()
            if job.state == "active":
                job.control.stop()  # _fetch reports the end
                return True
            if not self.open and not self.building:
                return False
            job.state = "cancelled"
            self.changed.notify_all()
            if self.building and self.process and self.process.poll() is None:
                self.process.terminate()  # built again without this app
        self.emit("cancelled", app=app)
        return True

    def _fetch(self, app, job):
        """Find and download one app; a failure stays with that app."""
        state = "failed"
        try:
            job.control.enter(lambda: self.emit("waiting", app=app))
            self.emit("checking", app=app)
            job.release = self._release(app)
            job.control.check()
            self._download(app, job.release, job.control)
            state = "ready"
        except download.Stopped:
            state = "cancelled"
        except (UpdateError, download.DownloadError, SourceError, OSError, KeyError, subprocess.SubprocessError) as error:
            job.error = str(error) if isinstance(error, UpdateError) else \
                f"{app.name} could not be downloaded: {error}" if job.release else f"{app.name}: {error}"
        except Exception as error:  # a waiting update must always hear the end
            job.error = f"{app.name}: {type(error).__name__}: {error}"
        finally:
            job.control.leave()
            with self.changed:
                if state == "ready" and job.control.stopped.is_set():
                    state = "cancelled"
                job.state = state
                self.emit("downloaded" if state == "ready" else state, app=app, **({"error": job.error} if state == "failed" else {}))
                self.changed.notify_all()

    def _download(self, app, release, control):
        for item in release.downloads:
            item.size = item.size or sources.remote_size(item.url)
        total = sum(item.size or 0 for item in release.downloads) or None
        finished = 0
        for item in release.downloads:
            def report(state, done, size, speed, wait, finished=finished):
                self.emit("downloading", app=app, state=state, done=finished + done, total=total, speed=speed, wait=wait)

            report("downloading", download.partial_size(item, app.id, self.state / "downloads"), item.size, 0, 0)
            download.fetch_to_store(item, app.id, self.state / "downloads", control, report)
            finished += item.size or 0

    def _release(self, app):
        pinned, latest = read_pins(self.repo)[app.id], app.latest()
        if is_newer(latest, pinned["version"]):
            return app.resolve(latest)
        if is_newer(pinned["version"], installed_versions(self.repo)[app.id]):
            return sources.Release(pinned)  # pinned but not installed yet
        raise UpdateError(f"{app.name} is already up to date")

    def _begin(self, apps):
        """Start the downloads, side by side; others can join from now on."""
        self.control.slots = download.Slots(PARALLEL)
        with self.changed:
            self.open = not self.control.stopped.is_set()
        for app in apps:
            self.add(app)

    def _end(self):
        """Wait for the downloads. Nobody joins afterwards."""
        with self.changed:
            self.changed.wait_for(lambda: all(job.state != "active" for job in self.jobs.values()))
            self.open = False

    def _collect(self):
        self._end()
        self._check()
        ready = self._ready()
        if not ready:
            errors = [job.error for job in self.jobs.values() if job.error]
            if errors:
                raise UpdateError("\n".join(errors))
            raise Cancelled
        return ready

    def _ready(self):
        return {app: job.release.pin for app, job in self.jobs.items() if job.state == "ready"}

    def _build_apps(self, tree, link, before):
        """Build with every app that is ready and builds; (pins, failed)."""
        failed = []
        while True:
            with self.changed:
                self.building, self.interrupted = True, False
                pins = {app: pin for app, pin in self._ready().items() if app not in failed}
            if not pins:
                raise Cancelled
            write_pins(tree, {app: pins.get(app, before[app.id]) for app in self.jobs})
            worked, log = self._build(tree, link)
            with self.changed:
                if any(self.jobs[app].state != "ready" for app in pins):
                    continue  # one was cancelled meanwhile
                if self.interrupted and not worked:
                    continue
                self.building = False
            if worked:
                return pins, failed
            broken = [app for app in blame(list(pins), log) if app not in failed]
            if failed and not broken:
                raise UpdateError("The system did not build; nothing was changed", log[-8000:])
            if not broken or len(broken) == len(pins):
                names = ", ".join(app.name for app in broken or pins)
                raise UpdateError(f"{names} did not build; nothing was changed", log[-8000:])
            failed += broken

    def update(self, apps):
        """Update the apps. Returns the installed Plan."""
        lock = self._lock()
        work = Path(tempfile.mkdtemp(prefix="nixbox-"))
        try:
            self._require_space()
            before, installed = read_pins(self.repo), installed_versions(self.repo)
            self._begin(apps)
            tree = self._stage(work / "checkout")

            # What the checkout builds without these updates, evaluated while
            # the downloads run: config edits that are not active yet would be
            # installed along with them.
            with ThreadPoolExecutor(max_workers=1) as pool:
                baseline = pool.submit(self._evaluate, tree)
                self._collect()
                self.emit("preparing")
                pending = baseline.result() != str(PROFILE.resolve())

            self.emit("building")
            link = work / "system"
            pins, failed = self._build_apps(tree, link, before)

            system = link.resolve()
            next_boot = self._next_boot(system, any(app.kernel_module for app in pins))
            diff = self._diff(system)
            plan = Plan([(app, installed[app.id], pin["version"]) for app, pin in pins.items()],
                        failed, other_changes(diff, list(pins)), pending, next_boot, diff,
                        [job.error for job in self.jobs.values() if job.error])
            if not self.confirm(plan):
                raise Cancelled
            current = str(PROFILE.resolve())
            clean = self._install(system, next_boot)
            write_pins(self.repo, pins)
            history.record(self.state, history.Event(
                history.UPDATE, [[app.name, old, new] for app, old, new in plan.updates], current, str(system),
                pins={app.id: [before[app.id], pin] for app, pin in pins.items() if before[app.id] != pin}))
            if not clean:
                raise Unclean("Updated", self.log)
            return plan
        finally:
            for child in self.control.children:
                child.stop()
            self._end()
            shutil.rmtree(work, ignore_errors=True)
            lock.rmdir()
