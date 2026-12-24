"""What the NixOS module says about this computer (nix/module.nix).

Everything that differs between two configurations is in this file. Standard
library only, because app definitions are also read in CI (pin.py).
"""

import json
import os
from dataclasses import dataclass, field, fields
from pathlib import Path

FILE = Path("/etc/nixbox/config.json")


@dataclass(frozen=True)
class Settings:
    flake: str = ""  # the checkout of the NixOS configuration
    configuration: str = "default"  # nixosConfigurations.<this>
    # Which file of the checkout holds an app's pin. The first belongs to this
    # computer and changes only when asked. The second, if there is one, is
    # also refreshed elsewhere, for example by a nightly job.
    pins: str = "nixbox/versions.json"
    sharedPins: str | None = None
    apps: list = field(default_factory=list)  # see sources.define
    addedApps: str = "added-apps"  # a folder of the checkout
    sandbox: bool = False  # whether windowed apps can be added
    permissions: dict = field(default_factory=dict)  # further presets of that sandbox: what they allow
    persistRoot: str | None = None  # where a home folder that is emptied at boot keeps its data
    system: dict | None = None  # the system update, None when it is off


def load():
    try:
        saved = json.loads(Path(os.environ.get("NIXBOX_CONFIG") or FILE).read_text())
    except FileNotFoundError:
        return Settings()
    return Settings(**{known.name: saved[known.name] for known in fields(Settings) if known.name in saved})


SETTINGS = load()
