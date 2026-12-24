"""Answers kept from the last time, shown at once while new ones are fetched."""

import json
import time

from .engine import state_path


def load(name, key=None, folder=None):
    """(data, when it was saved), or (None, 0). `key` says what the answer
    depends on; an answer for another key is not used."""
    try:
        saved = json.loads(((folder or state_path()) / "cache" / f"{name}.json").read_text())
        return (saved["data"], float(saved["time"])) if saved["key"] == key else (None, 0)
    except (OSError, ValueError, KeyError, TypeError):
        return None, 0


def save(name, data, key=None, folder=None):
    """Losing an answer only costs time, so a full disk is no error."""
    place = (folder or state_path()) / "cache"
    try:
        place.mkdir(parents=True, exist_ok=True)
        temporary = place / f"{name}.json.new"
        temporary.write_text(json.dumps({"key": key, "time": time.time(), "data": data}))
        temporary.replace(place / f"{name}.json")
    except OSError:
        pass
