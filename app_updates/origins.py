"""Which apps the packages of a system update belong to.

Nix lists what it will download or build, not why. The installed system knows
that for every package it already has, found by name; a package that is new in
the update is followed through the new packages that need it.
"""

from collections import defaultdict
from dataclasses import dataclass

from .sizes import split_name
from .sources import is_newer

NAMELESS = {"source"}  # what Nix calls any unpacked download


@dataclass(frozen=True)
class Origin:
    name: str
    version: str
    before: str | None  # installed version, "" when it has none, None for a new package
    app: bool  # is an app itself
    apps: tuple  # names of the apps that need it
    nixos: bool  # belongs to NixOS itself; with no apps either, nothing is known


class Origins:
    def __init__(self, sizes, references):
        """references: {new store path: [store paths it needs]}"""
        self.sizes, self.known = sizes, defaultdict(list)
        for id, node in sizes.nodes.items():
            self.known[split_name(id)[0]].append(id)
        self.users = defaultdict(list)
        for path, uses in references.items():
            for use in uses:
                if use != path:
                    self.users[use].append(path)
        self.found, self.of_name = {}, {}

    def _installed(self, name):
        """(is an app, names of its apps) of an installed package."""
        if name not in self.of_name:
            nodes = [self.sizes.nodes[id] for id in self.known.get(name, ())]
            apps = {user.name for node in nodes for user in self.sizes.used_by(node.id)} - {name}
            self.of_name[name] = any(node.app for node in nodes), apps
        return self.of_name[name]

    def of(self, path):
        if path not in self.found:
            name, version = split_name(path.removesuffix(".drv"))
            ids = self.known.get(name, ()) if name not in NAMELESS else ()
            app, apps = self._installed(name) if ids else (False, set())
            nixos = bool(ids)
            if not ids:
                # Up through the new packages, as far as the first known ones.
                seen, stack, apps = {path}, [path], set()
                while stack:
                    for user in self.users[stack.pop()]:
                        if user in seen:
                            continue
                        seen.add(user)
                        above = split_name(user)[0]
                        if above in self.known and above not in NAMELESS:
                            nixos = True
                            is_app, more = self._installed(above)
                            apps |= more | ({above} if is_app else set())
                        else:
                            stack.append(user)
            versions = sorted({self.sizes.nodes[id].version for id in ids})
            before = None if not ids else version if version in versions else ""
            for old in versions if before == "" else ():  # the newest of the older ones
                if old and is_newer(version, old) and (not before or is_newer(old, before)):
                    before = old
            self.found[path] = Origin(name, version, before, app, tuple(sorted(apps, key=str.lower)), nixos and not app and not apps)
        return self.found[path]


def describe(origin):
    """[lines] for people: which version, and for what."""
    lines = []
    if origin.before is None:
        lines.append(f"{origin.version} · new".removeprefix(" · ") if origin.version else "New")
    elif origin.version:
        lines.append(f"{origin.version}, built again with newer parts" if origin.before == origin.version else
                     f"{origin.before} → {origin.version}" if origin.before else origin.version)
    if origin.app:
        lines.append("One of your apps" + (f", also used by {_some(origin.apps)}" if origin.apps else ""))
    elif origin.apps:
        lines.append(f"Belongs to {origin.apps[0]}" if len(origin.apps) == 1 else f"Used by {_some(origin.apps)}")
    elif origin.nixos:
        lines.append("Part of NixOS itself")
    else:
        lines.append("Only used while building, or by nothing you had before")
    return lines


def _some(names, most=4):
    more = f" and {len(names) - most} more" if len(names) > most else ""
    return ", ".join(names[:most]) + more
