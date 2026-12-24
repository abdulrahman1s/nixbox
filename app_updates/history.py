"""What this program installed, changed and removed, and how to undo it.

One line of JSON per event in the state folder. An event keeps what undo needs:
the old and new text of edited files, the old and new version pins, and the
system before and after.
"""

import json
import time
from dataclasses import asdict, dataclass, field

UPDATE, SYSTEM, ADD, REMOVE, CHANGE, UNDO = "update", "system", "add", "remove", "change", "undo"
KEEP = 500


@dataclass
class Event:
    kind: str
    items: list  # [name, old version, new version], versions can be ""
    before: str = ""  # store path of the system
    after: str = ""
    edits: dict = field(default_factory=dict)  # {file: [old text, new text]}
    pins: dict = field(default_factory=dict)  # {app: [old pin, new pin]}
    undoes: float = 0  # `time` of the event this one took back
    time: float = 0

    @property
    def names(self):
        return ", ".join(item[0] for item in self.items) or "System"

    @property
    def title(self):
        if self.kind == SYSTEM:
            return "Updated the system"
        verb = {UPDATE: "Updated", ADD: "Added", REMOVE: "Removed", CHANGE: "Changed", UNDO: "Took back:"}[self.kind]
        return f"{verb} {self.names}"

    @property
    def detail(self):
        moved = [f"{old} → {new}" if len(self.items) == 1 else f"{name} {old} → {new}" for name, old, new in self.items if old and new]
        return ", ".join([time.strftime("%d %b %Y, %H:%M", time.localtime(self.time)), *moved])


def file(state):
    return state / "history.jsonl"


def record(state, event):
    """Never fails: the change itself has already happened."""
    event.time = event.time or time.time()
    try:
        state.mkdir(parents=True, exist_ok=True)
        with open(file(state), "a") as output:
            output.write(json.dumps(asdict(event), ensure_ascii=False) + "\n")
        lines = file(state).read_text().splitlines()
        if len(lines) > KEEP + 50:
            temporary = file(state).with_suffix(".new")
            temporary.write_text("\n".join(lines[-KEEP:]) + "\n")
            temporary.replace(file(state))
    except OSError:
        pass


def load(state):
    """Every Event, newest first."""
    events = []
    try:
        lines = file(state).read_text().splitlines()
    except OSError:
        return []
    for line in lines:
        try:
            events.append(Event(**json.loads(line)))
        except (ValueError, TypeError):
            continue  # cut short by a crash
    return events[::-1]


def undone(events):
    """The times of events that were taken back and not since brought again."""
    found = set()
    for event in reversed(events):
        if event.undoes:
            found.add(event.undoes)
            if event.undoes in {other.time for other in events if other.kind == UNDO}:
                # Undoing an undo brings the original back.
                original = next(other for other in events if other.time == event.undoes)
                found.discard(original.undoes)
    return found
