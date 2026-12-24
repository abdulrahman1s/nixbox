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

USER_AGENT = "app-updates"
TIMEOUT = 20
ATTEMPTS = 3

# Which files hold the pins; the same one twice when there is only one.
LOCAL = SETTINGS.pins
SHARED = SETTINGS.sharedPins or LOCAL
PIN_FILES = tuple(dict.fromkeys((SHARED, LOCAL)))
# Apps added from the window, a folder each (add.py, nix/added-apps.nix).
ADDED = SETTINGS.addedApps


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


def _open(url, method="GET", headers=None, opener=None):
    request = urllib.request.Request(url, method=method, headers={"User-Agent": USER_AGENT, **(headers or {})})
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


def fetch(url):
    def read():
        # A release with many files is described in megabytes of JSON.
        with _open(url, headers={"Accept-Encoding": "gzip"}) as response:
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


def fetch_json(url):
    try:
        return json.loads(fetch(url))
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


def prefetch_hash(url):
    result = subprocess.run(["nix", "store", "prefetch-file", "--json", url], capture_output=True, text=True)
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
    icon: str | None = None  # icon theme name
    package: str | None = None  # Nix pname, when it differs from the id
    aliases: tuple = ()
    # Pinned for the flake's package outputs, but not installed here.
    hidden: bool = False
    added: bool = False  # from the added-apps folder
    # Other files of the tagged source that the package needs: {pin field: path}.
    extra: dict = field(default_factory=dict)

    @property
    def pname(self):
        return self.package or self.id

    def latest(self):
        raise NotImplementedError

    def resolve(self, version):
        raise NotImplementedError

    def _extra_pins(self, version):
        return {name: prefetch_hash(f"https://raw.githubusercontent.com/{self.repo}/{self.tag.format(v=version)}/{path}") for name, path in self.extra.items()}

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
        return Release({"version": version, "hash": download.hash, **self._extra_pins(version)}, [download])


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
        return Release({"version": version, "hash": integrity, **self._extra_pins(version)}, [Download(self.url(version), integrity)])


KINDS = {"github": GitHubApp, "npm": NpmApp, "claude-code": Claude, "chatgpt": ChatGPT}
NAMES = {"listTags": "list_tags", "allNotes": "all_notes", "extraFiles": "extra"}  # in JSON: in this file


# What an app.json may say about its releases, as in the module's `apps`.
RELEASE = ("type", "repo", "tag", "asset", "pattern", "listTags", "allNotes", "extraFiles")


def define(info):
    """The app that an entry of the module's `apps` option describes."""
    values = {NAMES.get(name, name): value for name, value in info.items() if value is not None}
    kind, pins = values.pop("type", "github"), values.pop("pins", "shared")
    try:
        return KINDS[kind](**{**values, "aliases": tuple(values.get("aliases", ())), "file": LOCAL if pins == "local" else SHARED})
    except (KeyError, TypeError) as error:
        raise SourceError(f"the definition of {info.get('id', 'an app')} is wrong: {error}") from error


APPS = [define(info) for info in SETTINGS.apps]


def added_app(id, info):
    """The app that an added-apps/<id>/app.json describes."""
    given = {name: info[name] for name in RELEASE if name in info}
    app = define({**given, "id": id, "name": info["name"], "summary": info["summary"], "icon": info["icon"] or None, "pins": "local",
                  "aliases": [info["command"], *info.get("aliases", ())]})
    app.added = True
    return app


def register(repo):
    """Bring APPS in line with the added-apps folder of a checkout. An app
    that is already known stays the same object."""
    found = {}
    for file in sorted((repo / ADDED).glob("*/app.json")):
        try:
            found[file.parent.name] = added_app(file.parent.name, json.loads(file.read_text()))
        except (OSError, ValueError, KeyError, TypeError, SourceError):
            continue  # Nix reports what is wrong with it
    APPS[:] = [app for app in APPS if not getattr(app, "added", False) or app.id in found]
    known = {app.id for app in APPS}
    APPS.extend(app for id, app in found.items() if id not in known)


def find(name):
    wanted = name.casefold()
    for app in APPS:
        if wanted in (app.id, app.name.casefold(), *app.aliases):
            return app
    return None
