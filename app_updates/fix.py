"""Repair an app that add.py added, or change what its sandbox allows."""

import json

from . import engine, history, sources
from .add import ANSWERED, Found, PackageWriter, problem_with
from .change import Proposal
from .engine import UpdateError
from .sources import ADDED, SourceError


class Fixer(PackageWriter):
    """`complaint`: what the user says is wrong, "" to only change `access`,
    the new {"presets": […], "folders": […]}. `pictures`: files that show it."""

    def __init__(self, id, complaint, access, *args, pictures=(), **options):
        super().__init__(*args, **options)
        self.id, self.complaint, self.access = id, complaint.strip()[:2000], access
        self.pictures = list(pictures)

    def _change(self, tree, work, before):
        self.emit("finding")
        id, folder = self.id, tree / ADDED / self.id
        info, package = json.loads((folder / "app.json").read_text()), (folder / "package.nix").read_text()
        version = engine.read_pins(tree)[id]["version"]
        old = {**info}
        info.setdefault("category", "Other")
        info.update(self.access or {})
        previous = {"possible": True, "reason": "", "note": "", **{field: info[field] for field in ANSWERED},
                    "sandbox": info.get("sandbox", True), "package": package}
        if problem := problem_with(previous, id, version, lambda _folder: False):
            raise UpdateError(problem[0].upper() + problem[1:])
        self._describe(tree, id, info, package)

        if self.complaint or self.pictures:
            if not self.assistant:
                raise UpdateError("This needs Claude Code or Codex, and neither is installed")
            self.emit("inspecting")
            facts = self._gather(tree, work, id, info, version)
            self.emit("trying")
            worked, log = self._build_parts(tree, work, id)
            seen = (self._start_once(work, info) or f"In an automatic trial it started. Its output:\n{self.trial.get('log', '')[-3000:]}") if worked else log
            told = [self.complaint] if self.complaint else []
            if self.pictures:
                told.append(f"The user attached {len(self.pictures)} picture(s), such as screenshots, that show the problem.")
            told = "\n\n".join(told)
            answer = self._write_package(tree, work, id, info, info["repo"], version, facts, previous,
                                         f"The app is installed, but the user reports this problem:\n{told}\n\n{seen}\n\n"
                                         "Change what fixes the user's problem, and as little else as possible.")
        else:
            answer = previous
            self.emit("trying")
            worked, log = self._build_parts(tree, work, id)
            if not worked:
                raise UpdateError("The app does not build with these permissions", log[-6000:])
            self._start_once(work, info)
        self.emit("proving")
        listing = before.result()
        lost, gained = self.difference(listing, self._packages(tree))
        if lost or gained:
            raise UpdateError("This would change other apps as well, so it was stopped", f"removed: {lost}\nadded: {gained}")
        if not self._shown():
            raise UpdateError("Nothing had to be changed. The app started in the trial, so describe more exactly what goes wrong")

        def propose(_system):
            more = sorted(set(info["presets"] + info["folders"]) - set(old["presets"] + old["folders"]))
            less = sorted(set(old["presets"] + old["folders"]) - set(info["presets"] + info["folders"]))
            text = [answer["note"].strip()[:400]] if answer["note"].strip() else []
            text += [f"It may now also use: {self.access_text(more)}."] * bool(more) + [f"It may no longer use: {self.access_text(less)}."] * bool(less)
            text += [self.trial_text()] if self.trial_text() else []
            return Proposal(f"Change {info['name']}?", "\n\n".join(text) or "Its package changes; what it may use stays the same.",
                            "Change", ("What changes", self._shown()))

        next_boot = self._finish(tree, work, listing, propose, history.Event(history.CHANGE, [[info["name"], "", ""]]))
        sources.register(self.repo)
        return info["name"], next_boot

    def _gather(self, tree, work, id, info, version):
        try:
            about = sources.fetch_json(f"https://api.github.com/repos/{info['repo']}")
            readme = sources.fetch(f"https://raw.githubusercontent.com/{info['repo']}/HEAD/README.md").decode(errors="replace")
        except SourceError:
            about, readme = {}, ""
        found = Found(info["repo"], version, info.get("tag", ""), info.get("asset", "not on GitHub"), info.get("pattern", ""), info.get("listTags", False), about, readme)
        return self._facts(id, found, self._inspect(tree, work, id))
