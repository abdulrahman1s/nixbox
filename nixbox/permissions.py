"""What apps may use, in words, for the window and the command line."""

from dataclasses import dataclass

from . import sources
from .add import FOLDERS, PRESETS
from .settings import SETTINGS

TITLES = {"network": "Internet", "webcam": "Camera", "audio": "Sound and microphone", "portals": "File chooser and links", "notifications": "Notifications",
          "gpu": "Graphics card", "wayland": "Windows", "x11": "Old-style windows (X11)", "systray": "Tray icon", "mpris": "Media keys", "usb": "USB devices",
          "bluetooth": "Bluetooth", "controller": "Game controllers"}
# "nixbox-" icons are Adwaita's, installed by nix/package.nix: many themes lack some.
ICONS = {"network": "nixbox-network-wireless-symbolic", "webcam": "nixbox-camera-web-symbolic", "audio": "nixbox-audio-input-microphone-symbolic", "usb": "nixbox-drive-removable-media-symbolic",
         "bluetooth": "nixbox-bluetooth-active-symbolic", "controller": "nixbox-input-gaming-symbolic", "notifications": "nixbox-preferences-system-notifications-symbolic",
         "folders": "nixbox-folder-symbolic", "wayland": "nixbox-window-new-symbolic", "x11": "nixbox-window-new-symbolic", "gpu": "nixbox-video-display-symbolic",
         "portals": "nixbox-document-open-symbolic", "mpris": "nixbox-media-playback-start-symbolic"}
# The ones that matter to privacy first.
ORDER = ("webcam", "audio", "network", "usb", "bluetooth")
HARMLESS = ("wayland", "gpu", "portals", "notifications", "systray", "mpris", "controller")


@dataclass(frozen=True)
class Permission:
    kind: str  # "presets" or "folders", where app.json has it
    name: str
    title: str
    text: str
    icon: str

    @property
    def sensitive(self):
        return self.name not in HARMLESS


def _first_up(text):
    return text[:1].upper() + text[1:]


def known(info=None):
    """Every permission there is; `info` adds those that only this app.json has."""
    presets = {**PRESETS, **SETTINGS.permissions}
    presets.update({name: "" for name in (info or {}).get("presets", ()) if name not in presets})
    names = sorted(presets, key=lambda name: (name in HARMLESS, ORDER.index(name) if name in ORDER else len(ORDER)))
    found = [Permission("presets", name, TITLES.get(name) or _first_up(name.replace("-", " ")), _first_up(presets[name]),
                        ICONS.get(name, "nixbox-security-medium-symbolic")) for name in names]
    folders = [*FOLDERS, *(name for name in (info or {}).get("folders", ()) if name not in FOLDERS)]
    folders = [Permission("folders", name, f"{name} folder", "Read and change your files there", ICONS["folders"]) for name in folders]
    split = next((number for number, one in enumerate(found) if not one.sensitive), len(found))
    return found[:split] + folders + found[split:]


def held(permission, info):
    return permission.name in info.get(permission.kind, ())


def holders():
    """[(permission, apps that have it)], and the apps without a sandbox."""
    apps = sorted((app for app in sources.APPS if app.added and not app.indirect), key=lambda app: app.name.casefold())
    confined = [app for app in apps if app.confined]
    everything = {}
    for app in confined:
        everything.update({(one.kind, one.name): one for one in known(app.info)})
    order = {(one.kind, one.name): number for number, one in enumerate(known())}
    ordered = sorted(everything.values(), key=lambda one: order.get((one.kind, one.name), len(order)))
    return [(one, having) for one in ordered if (having := [app for app in confined if held(one, app.info)])], [app for app in apps if not app.confined]


def changed(info, allow, deny):
    """The new {"presets", "folders"}; names are looked up in any case. Raises
    ValueError with the name that does not exist."""
    names = {one.name.casefold(): one for one in known(info)}
    access = {kind: list(info[kind]) for kind in ("presets", "folders")}
    for given, wanted in ((allow, True), (deny, False)):
        for name in given:
            if not (one := names.get(name.casefold())):
                raise ValueError(name)
            if wanted and one.name not in access[one.kind]:
                access[one.kind].append(one.name)
            elif not wanted and one.name in access[one.kind]:
                access[one.kind].remove(one.name)
    return access
