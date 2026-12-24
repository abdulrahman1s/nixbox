"""Pin the newest release of every shared app, without a window or a system.

  app-updates-pin apps.json versions.json

For a nightly job. `apps.json` is the list given to the module's `apps`
option; the ones with `"pins": "local"` are left alone. Standard library only.
"""

import json
import sys
from pathlib import Path

from . import sources


def refresh(apps, file, report=print):
    pins = json.loads(file.read_text())
    before = json.dumps(pins)
    for app in apps:
        latest = app.latest()
        if latest != pins.get(app.id, {}).get("version"):
            pins[app.id] = app.resolve(latest).pin
        report(f"{app.id}: {latest}")
    if json.dumps(pins) != before:
        file.write_text(json.dumps(pins, indent=2, ensure_ascii=False) + "\n")


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__.strip())
    wanted = [info for info in json.loads(Path(sys.argv[1]).read_text()) if info.get("pins") != "local"]
    try:
        refresh([sources.define(info) for info in wanted], Path(sys.argv[2]))
    except sources.SourceError as error:
        sys.exit(f"app-updates-pin: {error}")


if __name__ == "__main__":
    main()
