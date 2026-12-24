"""How much space each installed app takes, and which dependencies it brings.

Packages share dependencies, so "the size of an app" has two honest answers:
everything it needs, or only what nothing else needs. Both come from the graph
of store paths. Under any package, each dependency is placed below the one
package that every route to it passes through (its dominator), so every
dependency appears once and the parts add up to the whole.
"""

import json
import re
import subprocess
from dataclasses import dataclass, field
from pathlib import Path

SYSTEM = Path("/run/current-system")
ROOT, SHARED, NIXOS = "system", "shared", "nixos"
OUTPUTS = r"(?:bin|dev|lib|out|man|doc|info|devdoc|data|static|dist|py)"


class SizeError(Exception):
    pass


@dataclass(eq=False)
class Node:
    id: str
    name: str
    version: str = ""
    own: int = 0  # bytes of the package's own files
    uses: list = field(default_factory=list)
    app: bool = False


@dataclass(eq=False)
class Part:
    """A place in the picture: a package with what belongs only below it."""
    node: Node
    size: int = 0
    parts: list = field(default_factory=list)  # largest first
    parent: "Part | None" = None


def split_name(path):
    """(name, version) of a store path."""
    text = path.rsplit("/", 1)[-1][33:]
    match = re.fullmatch(rf"(.+?)-(v?\d[^-]*(?:-(?!{OUTPUTS}$)[^-]+)*)(?:-({OUTPUTS}))?", text)
    if not match:
        return text.removesuffix("-sandboxed"), ""
    name, version, output = match.groups()
    name = name.removesuffix("-sandboxed")
    return f"{name} ({output})" if output not in (None, "out") else name, version


class Sizes:
    def __init__(self, info, apps):
        """info: {path: (bytes, references)}; apps: [[paths of one app]]."""
        self.nodes, self.owner = {}, {}
        owner = self.owner
        for paths in apps:
            # One app can be installed as several outputs, such as its manual.
            main = min(paths, key=lambda path: (len(path), path))
            name, version = split_name(main)
            self.nodes[main] = Node(main, name, version, app=True)
            owner.update(dict.fromkeys(paths, main))
        for path, (size, uses) in info.items():
            place = owner.setdefault(path, path)
            if place not in self.nodes:
                self.nodes[place] = Node(place, *split_name(path))
            self.nodes[place].own += size
        for path, (size, uses) in info.items():
            node = self.nodes[owner[path]]
            node.uses = list(dict.fromkeys(node.uses + [owner[use] for use in uses if use in owner and owner[use] != node.id]))
        self.users = {name: [] for name in self.nodes}
        for node in self.nodes.values():
            for use in node.uses:
                self.users[use].append(node.id)
        self.apps = [name for name, node in self.nodes.items() if node.app]
        self._full = {}

    def full(self, name):
        """Bytes of a package with everything it needs."""
        if name not in self._full:
            self._full[name] = sum(self.nodes[found].own for found in _reach([name], lambda at: self.nodes[at].uses))
        return self._full[name]

    def used_by(self, name):
        """The apps that need a package, directly or not."""
        found = _reach([name], self.users.__getitem__)
        return sorted((self.nodes[at] for at in found if self.nodes[at].app and at != name), key=lambda node: node.name.lower())

    def tree(self, name):
        """The Part for one package, holding all it needs."""
        return self._build(self.nodes[name], self.nodes[name].uses)

    def inside(self, part):
        """The Part for one app: what only it needs, `part` of the overview,
        and in one group what other apps need too."""
        node, own = part.node, _reach_parts(part)
        outside = list(dict.fromkeys(use for name in own for use in self.nodes[name].uses if use not in own))
        root = Part(node, self.full(node.id), list(part.parts))
        if outside:
            shared = self._build(Node(SHARED, "Shared with other apps", uses=outside), outside)
            shared.parent = root
            root.parts = _largest([*root.parts, shared])
        return root

    def overview(self, system):
        """The Part for the whole system: apps, what they share, and NixOS."""
        root = self._build(Node(ROOT, "This system", uses=[*self.apps, system]), [*self.apps, system])
        needed = _reach(self.apps, lambda at: self.nodes[at].uses)
        apps, shared = [], []
        for part in root.parts:
            if part.node.id == system:
                part.node = Node(NIXOS, "NixOS itself", own=part.node.own)
            (shared if part.node.id in needed and not part.node.app else apps).append(part)
        if shared:
            group = Part(Node(SHARED, "Shared by several apps"), sum(part.size for part in shared), shared, root)
            for part in shared:
                part.parent = group
            apps.append(group)
        root.parts = _largest(apps)
        return root

    def _build(self, root, uses):
        """Dominator tree below a node (Cooper, Harvey and Kennedy)."""
        follow = lambda at: uses if at == root.id else self.nodes[at].uses  # noqa: E731
        order, seen, stack = [], {root.id}, [(root.id, iter(uses))]
        while stack:
            at, rest = stack[-1]
            for use in rest:
                if use not in seen:
                    seen.add(use)
                    stack.append((use, iter(follow(use))))
                    break
            else:
                order.append(at)
                stack.pop()
        rank = {at: number for number, at in enumerate(order)}
        before = {at: [] for at in order}
        for at in order:
            for use in follow(at):
                before[use].append(at)
        above = {root.id: root.id}
        changed = True
        while changed:
            changed = False
            for at in reversed(order[:-1]):
                new = None
                for user in before[at]:
                    if user not in above:
                        continue
                    if new is None:
                        new = user
                        continue
                    while new != user:
                        while rank[new] < rank[user]:
                            new = above[new]
                        while rank[user] < rank[new]:
                            user = above[user]
                if above.get(at) != new:
                    above[at], changed = new, True
        parts = {at: Part(root if at == root.id else self.nodes[at]) for at in order}
        for at in order:  # everything below a package comes before it
            part = parts[at]
            part.size += part.node.own
            part.parts = _largest(part.parts)
            if at != root.id:
                part.parent = parts[above[at]]
                part.parent.size += part.size
                part.parent.parts.append(part)
        return parts[root.id]


def _largest(parts):
    return sorted(parts, key=lambda part: (-part.size, part.node.name))


def _reach_parts(part):
    found, stack = set(), [part]
    while stack:
        at = stack.pop()
        found.add(at.node.id)
        stack.extend(at.parts)
    return found


def _reach(start, follow):
    seen, stack = set(start), list(start)
    while stack:
        for name in follow(stack.pop()):
            if name not in seen:
                seen.add(name)
                stack.append(name)
    return seen


def _run(*command):
    result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode:
        raise SizeError(result.stderr.strip()[-1500:] or "Nix could not list the installed packages")
    return result.stdout


def load(system=SYSTEM):
    """(Sizes, store path of the system)."""
    system = str(system.resolve())
    raw = json.loads(_run("nix", "path-info", "--extra-experimental-features", "nix-command",
                          "--json", "--json-format", "1", "--recursive", system))
    info = {path: (entry["narSize"], entry["references"]) for path, entry in raw.items()}
    # `environment.systemPackages` and each user's `packages`.
    profiles = [Path(system) / "sw", *(Path(system) / "etc/profiles/per-user").glob("*")]
    installed = {path for profile in profiles for path in info[str(profile.resolve())][1] if path != str(profile.resolve())}
    apps = {}
    for path in installed:
        apps.setdefault(raw[path].get("deriver") or path, []).append(path)
    return Sizes(info, list(apps.values())), system
