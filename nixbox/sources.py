"""The pinned apps, and where each one publishes its releases.

Standard library only: pin.py runs this file in CI.
"""

import base64
import gzip
import http.client
import json
import os
import re
import subprocess
import time
import urllib.error
import urllib.request
from dataclasses import dataclass, field

from .settings import SETTINGS

USER_AGENT = "nixbox"
TIMEOUT = 20
ATTEMPTS = 3

# Which files hold the pins; the same one twice when there is only one.
LOCAL = SETTINGS.pins
SHARED = SETTINGS.sharedPins or LOCAL
PIN_FILES = tuple(dict.fromkeys((SHARED, LOCAL)))
# Apps added from the window, a folder each (add.py, nix/added-apps.nix).
ADDED = SETTINGS.addedApps


# In the order in which the window lists them.
CATEGORIES = ("AI", "Development", "Internet", "Media", "Office", "Games", "System", "Terminal", "Other")


class SourceError(Exception):
    """A release that cannot be found or does not look as expected."""


@dataclass
class Download:
    url: str
    hash: str  # SRI
    size: int | None = None

    @property
    def name(self):
        """The store name fetchurl gives the file, so a prefetch is reused."""
        return self.url.rsplit("/", 1)[-1]


@dataclass
class Notes:
    version: str
    date: str
    text: str  # Markdown


@dataclass
class Release:
    pin: dict  # what goes into the versions file
    downloads: list[Download] = field(default_factory=list)


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *_args):
        return None


class _SafeRedirect(urllib.request.HTTPRedirectHandler):
    """Never carries a login to another host."""

    def redirect_request(self, request, *args):
        following = super().redirect_request(request, *args)
        if following and following.host != request.host:
            following.remove_header("Authorization")
        return following


def _open(url, method="GET", headers=None, opener=None, data=None):
    request = urllib.request.Request(url, data, method=method, headers={"User-Agent": USER_AGENT, **(headers or {})})
    # Only GitHub's own API gets the token, never a download or another host.
    token = os.environ.get("GITHUB_TOKEN")
    if token and url.startswith("https://api.github.com/"):
        request.add_header("Authorization", f"Bearer {token}")
    return (opener or urllib.request.build_opener(_SafeRedirect)).open(request, timeout=TIMEOUT)


def patiently(request):
    """Run a small request again when the connection drops or the server fails."""
    for attempt in range(1, ATTEMPTS + 1):
        try:
            return request()
        except urllib.error.HTTPError as error:
            if error.code < 500 or attempt == ATTEMPTS:
                raise
        except (OSError, http.client.HTTPException):
            if attempt == ATTEMPTS:
                raise
        time.sleep(attempt)


def fetch(url, post=None, headers=None):
    """What an address answers; `post` is sent to it."""
    def read():
        # A release with many files is described in megabytes of JSON.
        with _open(url, "POST" if post else "GET", {"Accept-Encoding": "gzip", **(headers or {})}, data=post) as response:
            data = response.read()
            return gzip.decompress(data) if response.headers.get("Content-Encoding") == "gzip" else data

    try:
        return patiently(read)
    except urllib.error.HTTPError as error:
        if error.code in (403, 429) and "api.github.com" in url:
            raise SourceError("GitHub's hourly request limit is used up; try again later") from error
        raise SourceError(f"{url} answered {error.code}") from error
    except (OSError, EOFError, http.client.HTTPException) as error:
        raise SourceError(f"cannot reach {url.split('/')[2]}; check your connection") from error


def fetch_json(url, **options):
    try:
        return json.loads(fetch(url, **options))
    except ValueError as error:
        raise SourceError(f"{url} is not valid JSON") from error


def remote_size(url):
    """Download size in bytes, or None. Shown to the user, never relied on."""
    try:
        with _open(url, method="HEAD") as response:
            return int(response.headers.get("Content-Length") or 0) or None
    except (OSError, ValueError):
        return None


def sri(hex_digest):
    if not re.fullmatch(r"[0-9a-f]{64}", hex_digest or ""):
        raise SourceError("the release has no valid SHA-256 checksum")
    return "sha256-" + base64.b64encode(bytes.fromhex(hex_digest)).decode()


def prefetch_hash(url, unpack=False):
    """`unpack`: as fetchFromGitHub has it, which then finds it in the store."""
    result = subprocess.run(["nix", "store", "prefetch-file", "--json", *(["--unpack", "--name", "source"] if unpack else []), url], capture_output=True, text=True)
    if result.returncode:
        raise SourceError(f"cannot download {url}: {result.stderr.strip()[-300:]}")
    return json.loads(result.stdout)["hash"]


def version_key(version):
    return [int(part) for part in re.findall(r"\d+", version or "")]


def is_newer(candidate, current):
    return version_key(candidate) > version_key(current)


# Compared by identity, so apps can be dictionary keys.
@dataclass(eq=False)
class App:
    id: str  # key in the versions file
    name: str
    summary: str
    file: str = SHARED
    category: str = "Other"  # one of CATEGORIES
    icon: str | None = None  # icon theme name
    package: str | None = None  # Nix pname, when it differs from the id
    aliases: tuple = ()
    # Pinned for the flake's package outputs, but not installed here.
    hidden: bool = False
    added: bool = False  # from the added-apps folder
    # Other files of the tagged source that the package needs: {pin field: path}.
    extra: dict = field(default_factory=dict)
    # Installed by the configuration itself, perhaps inside another package,
    # so the names in the system need not show it.
    indirect: bool = False
    kernel_module: bool = False  # takes effect with a restart
    unpinned: bool = False  # its version comes with the system
    gui: bool = False
    confined: bool = False  # it runs in a sandbox, with permissions to manage
    fixable: bool = False  # fix.py can start it and read about it
    info: dict = field(default_factory=dict)  # its whole app.json

    @property
    def pname(self):
        return self.package or self.id

    def latest(self):
        raise NotImplementedError

    def resolve(self, version):
        raise NotImplementedError

    def _extra_pins(self, at):
        """`at`: the tag or commit."""
        return {name: prefetch_hash(f"https://raw.githubusercontent.com/{self.repo}/{at}/{path}") for name, path in self.extra.items()}

    def url(self, version):
        raise NotImplementedError

    def notes(self, version):
        """The web page about a release."""
        raise NotImplementedError

    def releases_between(self, installed, latest):
        """Versions worth showing notes for, newest first."""
        return [latest]

    def fetch_notes(self, version):
        """The Notes of one release, or None when it has none."""
        return None


def list_versions(repo, tag, pattern):
    """Every released version of a GitHub repository, from its tags."""
    try:
        result = subprocess.run(
            ["git", "ls-remote", "--tags", "--refs", f"https://github.com/{repo}", tag.format(v="*")],
            capture_output=True, text=True, timeout=TIMEOUT, env={**os.environ, "GIT_TERMINAL_PROMPT": "0"})
    except subprocess.TimeoutExpired:
        raise SourceError("cannot reach github.com; check your connection") from None
    if result.returncode:
        raise SourceError(f"cannot list the releases of {repo}")
    tags = (line.rsplit("refs/tags/", 1)[-1] for line in result.stdout.splitlines())
    return [version for name in tags if (version := tag_version(name, tag, pattern))]


def tag_version(name, tag, pattern):
    match = re.fullmatch(re.escape(tag).replace(r"\{v\}", f"({pattern})"), name)
    return match and match[1]


def versions_between(versions, installed, latest):
    found = {version for version in versions if is_newer(version, installed) and not is_newer(version, latest)}
    return sorted(found | {latest}, key=version_key, reverse=True)


def github_notes(repo, tag, version):
    try:
        release = fetch_json(f"https://api.github.com/repos/{repo}/releases/tags/{tag.format(v=version)}")
    except SourceError as error:
        if isinstance(error.__cause__, urllib.error.HTTPError) and error.__cause__.code == 404:
            return None  # tagged, but never released
        raise
    text = (release.get("body") or "").replace("\r\n", "\n").strip()
    if release.get("prerelease") or not text:
        return None
    return Notes(version, (release.get("published_at") or "")[:10], text)


@dataclass(eq=False)
class GitHubApp(App):
    repo: str = ""
    asset: str = ""  # `{v}` is the version
    tag: str = "v{v}"
    # Repositories that release several products need their tags listed.
    list_tags: bool = False
    pattern: str = r"\d+(?:\.\d+)+"
    # Off where nightly builds are tagged like releases.
    all_notes: bool = True

    def _version(self, tag):
        return tag_version(tag, self.tag, self.pattern)

    def releases_between(self, installed, latest):
        if not self.all_notes or installed == latest:
            return [latest]
        return versions_between(list_versions(self.repo, self.tag, self.pattern), installed, latest)

    def fetch_notes(self, version):
        return github_notes(self.repo, self.tag, version)

    def latest(self):
        if self.list_tags:
            versions = list_versions(self.repo, self.tag, self.pattern)
            if not versions:
                raise SourceError(f"{self.repo} has no matching release")
            return max(versions, key=version_key)
        # The web redirect, unlike the API, has no hourly limit.
        url = f"https://github.com/{self.repo}/releases/latest"
        try:
            patiently(lambda: _open(url, method="HEAD", opener=urllib.request.build_opener(_NoRedirect)))
            location = ""
        except urllib.error.HTTPError as error:
            location = error.headers.get("Location") or ""
            if error.code not in (301, 302):
                raise SourceError(f"{url} answered {error.code}") from error
        except OSError as error:
            raise SourceError("cannot reach github.com; check your connection") from error
        version = self._version(location.rsplit("/", 1)[-1])
        if not version:
            raise SourceError(f"{self.repo}'s latest release has an unexpected name")
        return version

    def url(self, version):
        return f"https://github.com/{self.repo}/releases/download/{self.tag.format(v=version)}/{self.asset.format(v=version)}"

    def notes(self, version):
        return f"https://github.com/{self.repo}/releases/tag/{self.tag.format(v=version)}"

    def _download(self, version):
        tag, name = self.tag.format(v=version), self.asset.format(v=version)
        release = fetch_json(f"https://api.github.com/repos/{self.repo}/releases/tags/{tag}")
        for asset in release.get("assets", []):
            if asset["name"] == name:
                url = self.url(version)
                digest = asset.get("digest") or ""
                checksum = sri(digest.removeprefix("sha256:")) if digest.startswith("sha256:") else prefetch_hash(url)
                return Download(url, checksum, asset.get("size"))
        raise SourceError(f"release {version} has no {name} yet")

    def resolve(self, version):
        download = self._download(version)
        return Release({"version": version, "hash": download.hash, **self._extra_pins(self.tag.format(v=version))}, [download])


@dataclass(eq=False)
class SourceApp(GitHubApp):
    """Built from a project's source: of its releases, or of its newest commit
    where it has none or they are rare."""

    follow: str = "releases"

    def _commits(self):
        """{version: commit}, newest first. The feed, unlike the API, has no
        hourly limit. The time of day tells commits of one day apart."""
        feed = fetch(f"https://github.com/{self.repo}/commits.atom").decode(errors="replace")
        found = re.findall(r"Grit::Commit/([0-9a-f]{40})</id>.*?<updated>(\d{4}-\d\d-\d\d)T(\d\d):(\d\d)[^<]*Z</updated>", feed, re.S)
        if not found:
            raise SourceError(f"{self.repo} lists no commits")
        versions = {}
        for commit, day, hour, minute in found:
            versions.setdefault(f"0-unstable-{day}.{hour}{minute}", commit)
        return versions

    def _commit(self, version):
        if commit := self._commits().get(version):
            return commit
        raise SourceError(f"{self.repo} changed during the check; try again")

    def latest(self):
        return next(iter(self._commits())) if self.follow == "commits" else super().latest()

    def releases_between(self, installed, latest):
        return [latest] if self.follow == "commits" else super().releases_between(installed, latest)

    def fetch_notes(self, version):
        return None if self.follow == "commits" else super().fetch_notes(version)

    def notes(self, version):
        return f"https://github.com/{self.repo}/commits" if self.follow == "commits" else super().notes(version)

    def url(self, version):
        name = self._commit(version) if self.follow == "commits" else f"refs/tags/{self.tag.format(v=version)}"
        return f"https://github.com/{self.repo}/archive/{name}.tar.gz"

    def resolve(self, version):
        pin = {"version": version}
        at = self.tag.format(v=version)
        if self.follow == "commits":
            pin["rev"] = at = self._commit(version)
        name = at if self.follow == "commits" else f"refs/tags/{at}"
        pin["hash"] = prefetch_hash(f"https://github.com/{self.repo}/archive/{name}.tar.gz", unpack=True)
        return Release({**pin, **self._extra_pins(at)})


@dataclass(eq=False)
class Claude(GitHubApp):
    """Announced on GitHub, published with checksums on Anthropic's server."""

    base = "https://downloads.claude.ai/claude-code-releases"

    def url(self, version):
        return f"{self.base}/{version}/linux-x64/claude.zst"

    def resolve(self, version):
        manifest = fetch_json(f"{self.base}/{version}/manifest.zst.json")
        if manifest.get("version") != version:
            raise SourceError("the Claude release and its official manifest disagree")
        platform = manifest["platforms"]["linux-x64"]
        download = Download(self.url(version), sri(platform["checksum"]), platform.get("size"))
        return Release({"version": version, "sha256": platform["checksum"]}, [download])


@dataclass(eq=False)
class ChatGPT(App):
    """A Debian repository; its index holds the version and the checksum."""

    base = "https://persistent.oaistatic.com/codex-app-prod/linux/deb"

    def _package(self):
        index = gzip.decompress(fetch(f"{self.base}/dists/stable/main/binary-amd64/Packages.gz")).decode()
        found = {}
        for stanza in index.split("\n\n"):
            fields = dict(re.findall(r"^([\w-]+): (.*)$", stanza, re.M))
            if fields.get("Package") == "chatgpt":
                found = fields
        version = found.get("Version")
        if not version or found.get("Filename") != f"pool/main/c/chatgpt/chatgpt_{version}_amd64.deb":
            raise SourceError("missing or invalid ChatGPT package metadata")
        return found

    def latest(self):
        return self._package()["Version"]

    def url(self, version):
        return f"{self.base}/pool/main/c/chatgpt/chatgpt_{version}_amd64.deb"

    def notes(self, version):
        return "https://chatgpt.com/download"

    def resolve(self, version):
        package = self._package()
        if package["Version"] != version:
            raise SourceError("ChatGPT was updated again during the check; try again")
        download = Download(self.url(version), sri(package.get("SHA256")), int(package.get("Size", 0)) or None)
        return Release({"version": version, "hash": download.hash}, [download])


@dataclass(eq=False)
class NpmApp(App):
    repo: str = ""  # where the release notes are, if anywhere
    tag: str = "v{v}"

    def releases_between(self, installed, latest):
        if not self.repo or installed == latest:
            return [latest]
        return versions_between(list_versions(self.repo, self.tag, r"\d+(?:\.\d+)+"), installed, latest)

    def fetch_notes(self, version):
        return github_notes(self.repo, self.tag, version) if self.repo else None

    def _package(self, version="latest"):
        return fetch_json(f"https://registry.npmjs.org/{self.id}/{version}")

    def latest(self):
        return self._package()["version"]

    def url(self, version):
        return f"https://registry.npmjs.org/{self.id}/-/{self.id}-{version}.tgz"

    def notes(self, version):
        return f"https://www.npmjs.com/package/{self.id}/v/{version}"

    def resolve(self, version):
        integrity = self._package(version)["dist"].get("integrity") or ""
        if not re.fullmatch(r"sha512-[A-Za-z0-9+/]{86}==", integrity):
            raise SourceError("the npm release has no valid checksum")
        return Release({"version": version, "hash": integrity, **self._extra_pins(self.tag.format(v=version))}, [Download(self.url(version), integrity)])


@dataclass(eq=False)
class VscodeApp(App):
    """An extension of the Visual Studio Marketplace, as publisher.name."""

    extension: str = ""

    gallery = "https://marketplace.visualstudio.com"

    def latest(self):
        asked = {"filters": [{"criteria": [{"filterType": 7, "value": self.extension}]}], "flags": 1 | 16}  # versions, with their properties
        answer = fetch_json(f"{self.gallery}/_apis/public/gallery/extensionquery", post=json.dumps(asked).encode(),
                            headers={"Accept": "application/json;api-version=3.0-preview.1", "Content-Type": "application/json"})
        found = [version["version"] for result in answer["results"] for extension in result["extensions"] for version in extension["versions"]
                 if version.get("targetPlatform") in (None, "linux-x64")
                 and not any(entry["key"].endswith(".PreRelease") and entry["value"] == "true" for entry in version.get("properties") or [])]
        if not found:
            raise SourceError(f"the marketplace has no {self.extension} for Linux")
        return max(found, key=version_key)

    def url(self, version):
        publisher, name = self.extension.split(".", 1)
        return f"{self.gallery}/_apis/public/gallery/publishers/{publisher}/vsextensions/{name}/{version}/vspackage"

    def notes(self, version):
        return f"{self.gallery}/items/{self.extension}/changelog"

    def resolve(self, version):
        return Release({"version": version, "hash": prefetch_hash(self.url(version))})


@dataclass(eq=False)
class PageApp(App):
    """Files that a web page links to, such as a Python package index."""

    page: str = ""  # ends with a slash
    asset: str = ""  # `{v}` is the version
    pattern: str = r"\d+(?:\.\d+)+"

    def _files(self):
        """{version: SHA-256 (hex) or None}"""
        name = re.escape(self.asset).replace(r"\{v\}", f"({self.pattern})")
        links = re.findall(r"""href=["']([^"']+)["']""", fetch(self.page).decode(errors="replace"))
        found = (re.fullmatch(rf"(?:[^#]*/)?{name}(?:#sha256=([0-9a-f]{{64}}))?", link) for link in links)
        return {match[1]: match[2] for match in found if match}

    def latest(self):
        if files := self._files():
            return max(files, key=version_key)
        raise SourceError(f"{self.page} has no matching file")

    def url(self, version):
        return self.page + self.asset.format(v=version)

    def notes(self, version):
        return self.page

    def resolve(self, version):
        digest, url = self._files().get(version), self.url(version)
        download = Download(url, sri(digest) if digest else prefetch_hash(url))
        return Release({"version": version, "hash": download.hash}, [download])


@dataclass(eq=False)
class NixpkgsApp(App):
    """Installed as nixpkgs has it, so a system update brings new versions."""

    attribute: str = ""

    def __post_init__(self):
        self.attribute, self.unpinned = self.attribute or self.id, True


KINDS = {"nixpkgs": NixpkgsApp, "github": GitHubApp, "source": SourceApp, "npm": NpmApp, "vscode": VscodeApp, "page": PageApp, "claude-code": Claude, "chatgpt": ChatGPT}
NAMES = {"listTags": "list_tags", "allNotes": "all_notes", "extraFiles": "extra"}  # in JSON: in this file


# What an app.json may say about its releases, as in the module's `apps`.
RELEASE = ("type", "attribute", "repo", "follow", "extension", "page", "tag", "asset", "pattern", "listTags", "allNotes", "extraFiles")


def define(info):
    """The app that an entry of the module's `apps` option describes."""
    values = {NAMES.get(name, name): value for name, value in info.items() if value is not None}
    kind, pins = values.pop("type", "github"), values.pop("pins", "shared")
    if values.get("category") not in CATEGORIES:
        values["category"] = "Other"
    try:
        return KINDS[kind](**{**values, "aliases": tuple(values.get("aliases", ())), "file": LOCAL if pins == "local" else SHARED})
    except (KeyError, TypeError) as error:
        raise SourceError(f"the definition of {info.get('id', 'an app')} is wrong: {error}") from error


APPS = [define(info) for info in SETTINGS.apps]


def added_app(id, info):
    """The app that an added-apps/<id>/app.json describes."""
    given = {name: info[name] for name in RELEASE if name in info}
    app = define({**given, "id": id, "name": info["name"], "summary": info["summary"], "icon": info["icon"] or None, "pins": "local",
                  "category": info.get("category"),
                  "aliases": [*filter(None, [info["command"]]), *info.get("aliases", ())]})
    app.added, app.indirect, app.kernel_module = True, not info.get("install", True), info.get("kernelModule", False)
    # Themes and libraries have no command.
    app.fixable = bool(info["command"] and info.get("repo"))
    app.info, app.gui = info, info.get("kind") == "gui"
    app.confined = app.gui and info.get("sandbox", True)
    return app


def register(repo):
    """Bring APPS in line with the added-apps folder of a checkout. An app
    that is already known stays the same object, with what changed."""
    found = {}
    for file in sorted((repo / ADDED).glob("*/app.json")):
        try:
            found[file.parent.name] = added_app(file.parent.name, json.loads(file.read_text()))
        except (OSError, ValueError, KeyError, TypeError, SourceError):
            continue  # Nix reports what is wrong with it
    APPS[:] = [app for app in APPS if not getattr(app, "added", False) or app.id in found]
    known = {app.id: app for app in APPS}
    for id, app in found.items():
        if id not in known:
            APPS.append(app)
        elif type(known[id]) is type(app) and known[id].added:
            known[id].__dict__.update(app.__dict__)


def find(name):
    wanted = name.casefold()
    for app in APPS:
        if wanted in (app.id, app.name.casefold(), *app.aliases):
            return app
    return None
