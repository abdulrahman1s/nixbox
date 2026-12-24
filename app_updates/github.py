"""What GitHub has for this system: new commits, CI, the binary cache and the
lock file.

CI can move flake.lock every night, build the system and fill a binary cache.
When everything is published, it stores the digest of the flake.lock it built
in the cache, so the cache itself says which commit can be installed without
compiling. Without such a cache only the new commits are shown. Nothing here
needs a GitHub login.
"""

import calendar
import hashlib
import json
import re
import subprocess
import time
import urllib.error
from dataclasses import asdict, dataclass, field

from . import cache, nixcache, sources
from .settings import SETTINGS
from .sources import SHARED, SourceError, is_newer

API = "https://api.github.com/repos"
OPTIONS = SETTINGS.system or {}
CACHE, DIGEST = (OPTIONS.get("cache") or "").rstrip("/"), OPTIONS.get("cacheDigest")  # CI's own cache, and the digest's place in it
CACHE_RUN, UPDATE_RUN = OPTIONS.get("cacheWorkflow"), OPTIONS.get("updateWorkflow")
LOCKS = 6  # commits to compare with the cache

READY, BUILDING, FAILED, WAITING = "ready", "building", "failed", "waiting"
UNCACHED = "uncached"  # there is no cache to ask


@dataclass
class Commit:
    sha: str
    date: str
    title: str


@dataclass
class Change:
    name: str
    old: str
    new: str


@dataclass
class State:
    commits: list[Commit]  # not in the checkout yet, newest first
    tip: str | None = None  # GitHub's newest commit, None when we have it
    cache: str = WAITING  # of the newest commit
    since: float = 0  # when its build started
    run: str = ""  # web page of that build
    ready: str | None = None  # the newest commit that needs no compiling
    changes: list[Change] = field(default_factory=list)  # inputs and app pins, up to `ready` or else `tip`
    failures: int = 0  # nightly updates that failed in a row
    failure: str = ""  # web page of the last one
    unpushed: bool = False  # the checkout has commits GitHub lacks
    digest: str = ""  # of the newest commit's lock file


def branch():
    return OPTIONS.get("branch") or "main"


def repo_name(repo):
    if OPTIONS.get("repo"):
        return OPTIONS["repo"]
    url = subprocess.run(["git", "remote", "get-url", "origin"], cwd=repo, capture_output=True, text=True).stdout
    found = re.search(r"github\.com[:/]([\w.-]+/[\w.-]+?)(?:\.git)?\s*$", url)
    if not found:
        raise SourceError("your configuration has no GitHub address; set programs.app-updates.system.repo")
    return found[1]


def file_at(name, sha, path):
    return sources.fetch(f"https://raw.githubusercontent.com/{name}/{sha}/{path}")


def digest(lock):
    return hashlib.sha256(lock).hexdigest()


def published():
    """The digest of the lock file whose system is completely in the cache."""
    for address, headers in nixcache.caches():
        if CACHE and address == CACHE:
            try:
                with sources._open(f"{address}/{DIGEST}", headers=headers) as response:
                    return response.read(200).decode().strip()
            except (OSError, ValueError):
                return None
    return None


def seconds(stamp):
    return calendar.timegm(time.strptime(stamp, "%Y-%m-%dT%H:%M:%SZ"))


def workflow(run, file):
    return bool(file) and run["path"].split("@")[0].endswith(f"/{file}")


def cache_state(tip, runs, matches):
    """(state, run) of the newest commit. `runs` newest first; `matches`: the
    cache was filled from the same lock file."""
    building = [run for run in runs if workflow(run, CACHE_RUN) or workflow(run, UPDATE_RUN)]
    own = [run for run in building if run["head_sha"] == tip and workflow(run, CACHE_RUN)]
    # A commit can change packages without changing the lock file.
    if matches and (not own or any(run["conclusion"] == "success" for run in own)):
        return READY, None
    # Whatever commit started it, a run builds the newest one.
    if active := [run for run in building if run["status"] != "completed"]:
        return BUILDING, min(active, key=lambda run: (run["status"] != "in_progress", run["created_at"]))
    if building and building[0]["conclusion"] not in ("success", "cancelled", "skipped"):
        return FAILED, building[0]
    return WAITING, building[0] if building else None


def failed_nights(runs):
    """(how many nightly updates failed in a row, page of the last one)"""
    nights = [run for run in runs if workflow(run, UPDATE_RUN)]
    if nights and nights[0]["status"] != "completed":
        return 0, ""  # a new attempt is on its way
    failed = []
    for run in nights:
        if run["conclusion"] != "failure":
            break
        failed.append(run)
    return len(failed), failed[0]["html_url"] if failed else ""


def _locked(lock):
    """{input: locked node} of the inputs the flake names itself."""
    nodes = lock["nodes"]
    return {name: nodes[node]["locked"] for name, node in nodes[lock["root"]]["inputs"].items()
            if isinstance(node, str) and "locked" in nodes[node]}


def lock_changes(ours, theirs):
    changes, before = [], _locked(ours)
    for name, new in _locked(theirs).items():
        old = before.get(name)
        if old and old.get("narHash") != new.get("narHash"):
            def show(node):
                return time.strftime("%Y-%m-%d", time.gmtime(node["lastModified"])) if node.get("lastModified") else (node.get("rev") or "?")[:7]
            changes.append(Change("NixOS packages" if name == "nixpkgs" else name, show(old), show(new)))
    return sorted(changes, key=lambda change: (change.name != "NixOS packages", change.name.lower()))


def pin_changes(ours, theirs):
    """Only of apps without their own Update button; a system update leaves the
    others alone (system.py)."""
    names, own = {app.id: app.name for app in sources.APPS}, {app.id for app in sources.APPS if not app.hidden}
    return [Change(names.get(id, id), ours[id]["version"], pin["version"]) for id, pin in theirs.items()
            if id in ours and id not in own and is_newer(pin["version"], ours[id]["version"])]


def _head(repo):
    return subprocess.run(["git", "rev-parse", "HEAD"], cwd=repo, capture_output=True, text=True).stdout.strip()


def remembered(repo, prefetched=None):
    """(the State of the last time, when that was), or (None, 0)."""
    saved, when = cache.load("github", [_head(repo), prefetched])
    try:
        return (State(**{**saved, "commits": [Commit(**entry) for entry in saved["commits"]],
                         "changes": [Change(**entry) for entry in saved["changes"]]}), when) if saved else (None, 0)
    except (KeyError, TypeError):
        return None, 0


def load(repo, prefetched=None):
    """The State. Raises SourceError when GitHub cannot be asked."""
    head = _head(repo)
    state = _load(repo, prefetched, head)
    cache.save("github", asdict(state), [head, prefetched])
    return state


def _load(repo, prefetched, head):
    name = repo_name(repo)
    try:
        compared = sources.fetch_json(f"{API}/{name}/compare/{head}...{branch()}?per_page=100")
        found, unpushed = compared["commits"], compared["behind_by"] > 0
    except SourceError as error:
        if not (isinstance(error.__cause__, urllib.error.HTTPError) and error.__cause__.code == 404):
            raise
        found, unpushed = sources.fetch_json(f"{API}/{name}/commits?sha={branch()}&per_page=30")[::-1], True
    commits = [Commit(entry["sha"], entry["commit"]["committer"]["date"][:10], entry["commit"]["message"].split("\n")[0])
               for entry in reversed(found)]
    runs = sources.fetch_json(f"{API}/{name}/actions/runs?branch={branch()}&per_page=40")["workflow_runs"]
    failures, failure = failed_nights(runs)
    if not commits:
        return State([], failures=failures, failure=failure, unpushed=unpushed)

    tip, cached = commits[0].sha, published()
    lock = file_at(name, tip, "flake.lock")
    state, run = cache_state(tip, runs, digest(lock) == cached) if CACHE else (UNCACHED, None)
    if tip == prefetched:
        state, run = READY, None
    # Until CI is done, an older commit may still be ready: the one the cache
    # was filled from, or the one the background job already downloaded.
    ready = tip if state == READY else None
    for number, commit in enumerate(commits):
        if ready:
            break
        if commit.sha == prefetched:
            ready = commit.sha
        elif cached and 0 < number < LOCKS and digest(file_at(name, commit.sha, "flake.lock")) == cached:
            ready = commit.sha
    chosen = ready or tip
    pins = json.loads(file_at(name, chosen, SHARED))
    changes = lock_changes(json.loads((repo / "flake.lock").read_text()), json.loads(lock if chosen == tip else file_at(name, chosen, "flake.lock")))
    return State(commits, tip, state, seconds(run["run_started_at"]) if run else 0, run["html_url"] if run else "", ready,
                 changes + pin_changes(json.loads((repo / SHARED).read_text()), pins), failures, failure, unpushed, digest(lock))


def describe(state):
    """(title, text) about the newest commit."""
    if not state.tip:
        return "Your configuration has everything from GitHub", ""
    count = len(state.commits)
    new = f"{count} new commit{'s' if count != 1 else ''}"
    minutes = max(0, int((time.time() - state.since) // 60))
    started = f"started {f'{minutes // 60} h {minutes % 60}' if minutes >= 60 else minutes} min ago"
    return {
        READY: ("The newest version is built and in your cache", f"{new}. Almost nothing has to be compiled here."),
        BUILDING: ("GitHub is building the newest version", f"{new}, {started}. Once it is done, your computer only downloads it."),
        FAILED: ("GitHub could not build the newest version", f"{new}. Updating to it now may fail, or compile a lot here."),
        WAITING: ("GitHub has not built the newest version yet", f"{new}. Updating to it now may compile a lot here."),
        UNCACHED: ("A newer version is on GitHub", f"{new}."),
    }[state.cache]
