"""Take back one event of the history.

App changes are undone forwards: the old pin or text goes back into today's
configuration and a new system is built, so everything done since then stays.
A system update cannot be taken apart like that; there the system from before
it is activated again.
"""

import subprocess
import tempfile
from pathlib import Path

from . import engine, history, sources, system
from .change import Changer, Proposal
from .engine import Cancelled, UpdateError


def reverse(now, old, new, file):
    """`now` without the change from `old` to `new`."""
    if now == new:
        return old
    if now == old:
        return now
    if None in (now, old, new):
        raise UpdateError(f"{file} was changed since then, so this cannot be undone automatically")
    with tempfile.TemporaryDirectory() as folder:
        for name, text in (("now", now), ("new", new), ("old", old)):
            (Path(folder) / name).write_text(text)
        merge = subprocess.run(["git", "merge-file", "-p", "now", "new", "old"], cwd=folder, capture_output=True, text=True)
    if merge.returncode:
        raise UpdateError(f"{file} was changed in the same place since then, so this cannot be undone automatically")
    return merge.stdout


class Undoer(Changer):
    def __init__(self, event, *args, **options):
        super().__init__(*args, **options)
        self.event = event

    def _change(self, tree, work, before):
        event = self.event
        self.emit("finding")
        for file, (old, new) in event.edits.items():
            path = tree / file
            self._write(tree, file, reverse(path.read_text() if path.exists() else None, old, new, file))
        sources.register(self.repo)
        known = {app.id: app for app in sources.APPS}
        sources.register(tree)  # a removed app is known again
        known |= {app.id: app for app in sources.APPS}
        now = engine.read_pins(tree)
        items = []
        for id, (old, new) in event.pins.items():
            if now.get(id) != new:
                raise UpdateError(f"{known[id].name if id in known else id} was changed again since then. Undo the newer change first")
            if id not in known:
                raise UpdateError(f"{id} is not known any more")
            self.pins[known[id]] = old
            items.append([known[id].name, (new or {}).get("version", ""), (old or {}).get("version", "")])
        engine.write_pins(tree, self.pins)
        listing = before.result()
        lost, gained = self.difference(listing, self._packages(tree))
        if not self.edits and not self.pins:
            raise UpdateError("There is nothing to undo")

        def propose(_system):
            text = [f"{name}: {old} → {new}" for name, old, new in items if old and new]
            text += [f"Removes {', '.join(lost)}."] * bool(lost) + [f"Installs {', '.join(gained)} again."] * bool(gained)
            text.append("Everything you did after it stays.")
            return Proposal(f"Undo “{event.title}”?", "\n\n".join(text), "Undo", ("What changes", self._shown()))

        next_boot = self._finish(tree, work, listing, propose, history.Event(
            history.UNDO, items or [[event.names, "", ""]], undoes=event.time))
        sources.register(self.repo)
        return next_boot


class SystemUndoer(engine.Updater):
    """Goes back to the system from before an event."""

    def __init__(self, event, *args, **options):
        super().__init__(*args, **options)
        self.event = event

    def run(self):
        lock = self._lock()
        try:
            self.emit("finding")
            target, current = Path(self.event.before), engine.PROFILE.resolve()
            if not (target / "bin/switch-to-configuration").exists():
                raise UpdateError("The system from before this update was cleaned up, so there is nothing to go back to")
            if target == current:
                raise UpdateError("That system is already the installed one")
            next_boot = system.must_wait(target)
            since = [event.title for event in history.load(self.state) if event.time > self.event.time]
            text = "The system from before this update is started again."
            if since:
                text += f"\n\nThis also takes back what came after it: {'; '.join(since[:6])}."
            text += "\n\nYour configuration files keep the new versions, so the next rebuild or update brings them back."
            if next_boot:
                text += "\n\nIt has another graphics driver, so it takes effect after a restart."
            self.emit("asking")
            if not self.confirm(Proposal("Go back to the previous system?", text, "Go Back", ("What changes", self._diff(target)))):
                raise Cancelled
            clean = self._install(target, next_boot)
            history.record(self.state, history.Event(history.UNDO, [["System update", "", ""]], str(current), str(target), undoes=self.event.time))
            if not clean:
                raise engine.Unclean("Installed", self.log)
            return next_boot
        finally:
            lock.rmdir()


def possible(event, repo):
    """Why an event cannot be undone, or None."""
    if event.kind == history.SYSTEM or event.kind == history.UNDO and not (event.edits or event.pins):
        return None if event.before and (Path(event.before) / "bin/switch-to-configuration").exists() else "The older system was cleaned up"
    if not event.edits and not event.pins:
        return "Nothing to undo"
    pins = engine.read_pins(repo)
    if any(pins.get(id) != new for id, (_old, new) in event.pins.items()):
        return "Changed again since"
    return None


def make(event):
    """The class that undoes an event."""
    return Undoer if event.edits or event.pins else SystemUndoer
