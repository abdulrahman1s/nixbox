"""What nixpkgs offers: a local index of the package list that NixOS publishes
for its channel, so that searching asks nobody and evaluates nothing."""

import gzip
import json
import os
import re
import time
from dataclasses import dataclass

from . import engine, sources

URL = "https://channels.nixos.org/nixos-unstable/packages.json.br"
AGE = 7 * 24 * 3600  # seconds until the list is fetched again
KEPT = ("attribute", "name", "version", "summary", "homepage", "free", "command")

# What to look at before searching. Packages the list does not have are left out.
PICKS = {
    "Internet": ("firefox", "thunderbird", "signal-desktop", "telegram-desktop", "vesktop", "qbittorrent", "localsend", "element-desktop"),
    "Media": ("vlc", "obs-studio", "gimp", "inkscape", "krita", "blender", "audacity", "kdePackages.kdenlive", "spotify", "jellyfin-desktop"),
    "Office": ("libreoffice", "obsidian", "zotero", "xournalpp", "kdePackages.okular", "anki"),
    "Development": ("vscodium", "zed-editor", "dbeaver-bin", "bruno", "godot", "gitg", "ghidra", "meld"),
    "Games": ("heroic", "prismlauncher", "lutris", "retroarch", "luanti", "supertuxkart"),
    "System": ("gparted", "btop", "keepassxc", "syncthing", "pika-backup", "mission-center", "resources"),
    "Terminal": ("ripgrep", "fd", "fzf", "bat", "yt-dlp", "ffmpeg", "tealdeer", "lazygit"),
}


@dataclass
class Package:
    attribute: str
    name: str
    version: str
    summary: str
    homepage: str
    free: bool
    command: str


def _objects(chunks):
    """(name, value) of every member of "packages", one at a time: read as a
    whole, the list takes gigabytes of memory."""
    decoder, chunks = json.JSONDecoder(), iter(chunks)
    text = next(chunks, "")
    while not (start := re.search(r'"packages"\s*:\s*\{', text)):
        more = next(chunks, None)
        if more is None:
            raise sources.SourceError("the package list does not look as expected")
        text += more
    at = start.end()
    member = re.compile(r'[\s,]*("(?:[^"\\]|\\.)*")\s*:\s*(?=\{)')
    while True:
        try:
            if re.compile(r"[\s,]*\}").match(text, at):
                return
            if not (match := member.match(text, at)):
                raise ValueError
            value, end = decoder.raw_decode(text, match.end())
        except ValueError:
            more = next(chunks, None)
            if more is None:
                raise sources.SourceError("the package list ended too early") from None
            text, at = text[at:] + more, 0
            continue
        yield json.loads(match[1]), value
        at = end


def _wanted(attribute):
    """Programs, not the libraries of a language: those have a set of their own."""
    return "." not in attribute or attribute.startswith("kdePackages.")


def _entry(attribute, value):
    """What to keep of a package, or None."""
    meta = value.get("meta") or {}
    if not _wanted(attribute) or meta.get("broken") or meta.get("insecure"):
        return None
    platforms = meta.get("platforms")
    if platforms is not None and "x86_64-linux" not in platforms:
        return None
    licenses = meta.get("license") or []
    licenses = licenses.get("licenses", [licenses]) if isinstance(licenses, dict) else licenses if isinstance(licenses, list) else []
    homepage = meta.get("homepage") or ""
    return [attribute, value.get("pname") or attribute, value.get("version") or "", " ".join((meta.get("description") or "").split()),
            homepage if isinstance(homepage, str) else next(iter(homepage), ""),
            all(one.get("free", True) for one in licenses if isinstance(one, dict)), meta.get("mainProgram") or ""]


def _file():
    return engine.state_path() / "cache/nixpkgs.json.gz"


def is_fresh():
    try:
        return time.time() - _file().stat().st_mtime < AGE
    except OSError:
        return False


def _text(response):
    import brotli
    import codecs
    unpack, decode = brotli.Decompressor(), codecs.getincrementaldecoder("utf-8")()
    while data := response.read(1 << 18):
        yield decode.decode(unpack.process(data))


def fetch():
    """Get the list again. Takes about ten seconds."""
    try:
        with sources._open(URL, headers={"Accept-Encoding": "br"}) as response:
            found = [entry for attribute, value in _objects(_text(response)) if (entry := _entry(attribute, value))]
    except OSError as error:
        raise sources.SourceError("cannot reach channels.nixos.org; check your connection") from error
    file = _file()
    file.parent.mkdir(parents=True, exist_ok=True)
    temporary = file.with_name(f"{file.name}.{os.getpid()}")
    temporary.write_bytes(gzip.compress(json.dumps(found, separators=(",", ":"), ensure_ascii=False).encode(), 5))
    temporary.replace(file)
    return [Package(*entry) for entry in found]


def load():
    """The packages, from the last time when that is recent or all there is."""
    def saved():
        return [Package(*entry) for entry in json.loads(gzip.decompress(_file().read_bytes()))]

    try:
        if is_fresh():
            return saved()
    except (OSError, ValueError, TypeError, EOFError):
        pass
    try:
        return fetch()
    except sources.SourceError:
        try:
            return saved()
        except (OSError, ValueError, TypeError, EOFError):
            pass
        raise


def _plain(text):
    return re.sub(r"[-_. ]+", "", text.casefold())


def search(packages, text, most=60):
    """The best matches first: by name, then by what the package is."""
    words, whole = re.split(r"[-_. ]+", text.casefold().strip()), _plain(text)
    if not whole:
        return []
    found = []
    for package in packages:
        short = _plain(package.attribute.rsplit(".", 1)[-1])
        summary = package.summary.casefold()
        if whole in (short, _plain(package.name)):
            score = 0
        elif short.startswith(whole):
            score = 1
        elif whole in short:
            score = 2
        elif all(word in short or re.search(rf"\b{re.escape(word)}", summary) for word in words):
            score = 3
        else:
            continue
        # Without a command it is hardly a program; a long name is a variant.
        found.append((score, not package.command, len(short), package.attribute, package))
    return [entry[-1] for entry in sorted(found, key=lambda entry: entry[:-1])[:most]]


def picks(packages):
    """{category: packages}, for the first look."""
    known = {package.attribute: package for package in packages}
    return {title: shown for title, names in PICKS.items() if (shown := [known[name] for name in names if name in known])}
