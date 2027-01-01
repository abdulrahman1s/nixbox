use serde_json::{Map, Value, json};

use crate::config::settings::SETTINGS;
use crate::utils::{capitalize, json as js};

/// What an assistant can ask for, and what it is told about it.
pub const PRESETS: [(&str, &str); 14] = [
    (
        "wayland",
        "a window on Wayland, with the desktop's theme and fonts",
    ),
    (
        "x11",
        "a window through Xwayland, only when the app cannot use Wayland",
    ),
    (
        "gpu",
        "graphics acceleration; nearly every windowed app needs it",
    ),
    ("audio", "playing sound"),
    (
        "microphone",
        "the microphone, and recording what other apps play; only for calls and recording",
    ),
    ("network", "the internet"),
    (
        "portals",
        "the system's file chooser and opening links in the browser",
    ),
    ("notifications", "desktop notifications"),
    ("systray", "an icon in the tray"),
    ("mpris", "media keys, for a media player"),
    ("webcam", "the camera"),
    ("controller", "game controllers"),
    ("bluetooth", "Bluetooth devices"),
    (
        "usb",
        "direct access to USB devices, for flashing or hardware tools",
    ),
];

pub const FOLDERS: [&str; 5] = ["Downloads", "Documents", "Pictures", "Videos", "Music"];

/// Left out of the trial before the user has agreed to anything; the same list
/// is in nix/added-apps.nix.
pub const LEFT_OUT_OF_TRIAL: [&str; 6] = [
    "audio",
    "microphone",
    "webcam",
    "usb",
    "bluetooth",
    "controller",
];

/// How a proposal names them. The others are not worth a word.
const ACCESS: [(&str, &str); 7] = [
    ("network", "internet"),
    ("microphone", "microphone"),
    ("webcam", "camera"),
    ("controller", "game controllers"),
    ("bluetooth", "Bluetooth"),
    ("usb", "USB devices"),
    ("x11", "other old-style (X11) windows"),
];

/// Title and icon in the window. The icons are Adwaita's under names of their
/// own, installed by nix/package.nix: many themes lack some.
const SHOWN: [(&str, &str, &str); 14] = [
    ("network", "Internet", "nixbox-network-wireless-symbolic"),
    ("webcam", "Camera", "nixbox-camera-web-symbolic"),
    (
        "microphone",
        "Microphone",
        "nixbox-audio-input-microphone-symbolic",
    ),
    ("audio", "Sound", "nixbox-audio-speakers-symbolic"),
    (
        "portals",
        "File chooser and links",
        "nixbox-document-open-symbolic",
    ),
    (
        "notifications",
        "Notifications",
        "nixbox-preferences-system-notifications-symbolic",
    ),
    ("gpu", "Graphics card", "nixbox-video-display-symbolic"),
    ("wayland", "Windows", "nixbox-window-new-symbolic"),
    (
        "x11",
        "Old-style windows (X11)",
        "nixbox-window-new-symbolic",
    ),
    ("systray", "Tray icon", "nixbox-security-medium-symbolic"),
    (
        "mpris",
        "Media keys",
        "nixbox-media-playback-start-symbolic",
    ),
    (
        "usb",
        "USB devices",
        "nixbox-drive-removable-media-symbolic",
    ),
    ("bluetooth", "Bluetooth", "nixbox-bluetooth-active-symbolic"),
    (
        "controller",
        "Game controllers",
        "nixbox-input-gaming-symbolic",
    ),
];

/// The ones that matter to privacy, the most important first.
const PRIVATE: [&str; 5] = ["webcam", "microphone", "network", "usb", "bluetooth"];

const HARMLESS: [&str; 8] = [
    "wayland",
    "gpu",
    "audio",
    "portals",
    "notifications",
    "systray",
    "mpris",
    "controller",
];

/// Where app.json has a permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PermissionKind {
    Preset,
    Folder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Permission {
    pub kind: PermissionKind,
    pub name: String,
    pub title: String,
    pub text: String,
    pub icon: &'static str,
}

impl Permission {
    pub fn is_sensitive(&self) -> bool {
        !HARMLESS.contains(&self.name.as_str())
    }

    /// An assistant can only suggest to take away the other ones.
    pub fn is_common(&self) -> bool {
        is_common(&self.name)
    }

    fn preset(name: &str, text: &str) -> Self {
        let shown = SHOWN.iter().find(|(known, _, _)| *known == name);
        Self {
            kind: PermissionKind::Preset,
            name: name.into(),
            title: shown.map_or_else(
                || capitalize(&name.replace('-', " ")),
                |(_, title, _)| (*title).into(),
            ),
            text: capitalize(text),
            icon: shown.map_or("nixbox-security-medium-symbolic", |(_, _, icon)| icon),
        }
    }

    fn folder(name: &str) -> Self {
        Self {
            kind: PermissionKind::Folder,
            name: name.into(),
            title: format!("{name} folder"),
            text: "Read and change your files there".into(),
            icon: "nixbox-folder-symbolic",
        }
    }
}

fn is_common(name: &str) -> bool {
    PRESETS.iter().any(|(known, _)| *known == name) || FOLDERS.contains(&name)
}

/// What the sandbox of an app allows, as app.json has it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grants {
    pub presets: Vec<String>,
    pub folders: Vec<String>,
}

impl From<&Value> for Grants {
    fn from(info: &Value) -> Self {
        Self {
            presets: js::texts(info, "presets"),
            folders: js::texts(info, "folders"),
        }
    }
}

impl Grants {
    fn of(&self, kind: PermissionKind) -> &Vec<String> {
        match kind {
            PermissionKind::Preset => &self.presets,
            PermissionKind::Folder => &self.folders,
        }
    }

    pub fn has(&self, permission: &Permission) -> bool {
        self.of(permission.kind).contains(&permission.name)
    }

    pub fn set(&mut self, permission: &Permission, allow: bool) {
        let names = match permission.kind {
            PermissionKind::Preset => &mut self.presets,
            PermissionKind::Folder => &mut self.folders,
        };
        match names.iter().position(|name| *name == permission.name) {
            None if allow => names.push(permission.name.clone()),
            Some(place) if !allow => {
                names.remove(place);
            }
            _ => (),
        }
    }

    /// Whether it may open a window.
    pub fn has_window(&self) -> bool {
        self.presets
            .iter()
            .any(|name| name == "wayland" || name == "x11")
    }

    /// Everything in one list.
    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.presets.iter().chain(&self.folders)
    }

    /// Those that are neither here nor in `known`.
    pub fn unknown_to(&self, known: &Self) -> Vec<&str> {
        let permissions = all_permissions(known);
        let mut unknown: Vec<&str> = self
            .names()
            .map(String::as_str)
            .filter(|name| !permissions.iter().any(|one| one.name == **name))
            .collect();
        unknown.sort_unstable();
        unknown
    }

    pub fn write_to(&self, info: &mut Map<String, Value>) {
        info.insert("presets".into(), json!(self.presets));
        info.insert("folders".into(), json!(self.folders));
    }

    /// With changes by name, in any case. Fails with the name that does not
    /// exist.
    pub fn changed(&self, allow: &[String], deny: &[String]) -> Result<Self, String> {
        let known = all_permissions(self);
        let mut changed = self.clone();
        let allowed = allow.iter().map(|name| (name, true));
        for (given, allow) in allowed.chain(deny.iter().map(|name| (name, false))) {
            let name = given.to_lowercase();
            let permission = known.iter().find(|one| one.name.to_lowercase() == name);
            changed.set(permission.ok_or(given)?, allow);
        }
        Ok(changed)
    }
}

/// Every permission there is, with those that only `grants` has.
pub fn all_permissions(grants: &Grants) -> Vec<Permission> {
    let mut presets: Vec<(&str, &str)> = PRESETS.to_vec();
    for (name, text) in &SETTINGS.permissions {
        let text = text.as_str().unwrap_or_default();
        match presets.iter_mut().find(|(known, _)| known == name) {
            Some(known) => known.1 = text,
            None => presets.push((name, text)),
        }
    }
    for name in &grants.presets {
        if !presets.iter().any(|(known, _)| known == name) {
            presets.push((name, ""));
        }
    }
    presets.sort_by_key(|(name, _)| {
        let place = PRIVATE.iter().position(|known| known == name);
        (HARMLESS.contains(name), place.unwrap_or(PRIVATE.len()))
    });
    let (sensitive, harmless): (Vec<_>, Vec<_>) = presets
        .into_iter()
        .map(|(name, text)| Permission::preset(name, text))
        .partition(Permission::is_sensitive);
    let others = grants
        .folders
        .iter()
        .map(String::as_str)
        .filter(|name| !FOLDERS.contains(name));
    let folders = FOLDERS.into_iter().chain(others).map(Permission::folder);
    sensitive
        .into_iter()
        .chain(folders)
        .chain(harmless)
        .collect()
}

/// How a proposal calls the ones worth mentioning.
pub fn describe_reach(grants: &Grants) -> Vec<String> {
    let presets = grants.presets.iter().filter_map(|name| {
        let known = ACCESS.iter().find(|(known, _)| known == name);
        known.map(|(_, text)| (*text).to_owned())
    });
    let folders = grants
        .folders
        .iter()
        .map(|folder| format!("your {folder} folder"));
    presets.chain(folders).collect()
}

/// The names of permissions, in words.
pub fn describe_permissions<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    let describe = |name: &'a str| -> String {
        if let Some((_, text)) = ACCESS.iter().find(|(known, _)| *known == name) {
            return (*text).into();
        }
        if FOLDERS.contains(&name) {
            return format!("your {name} folder");
        }
        let text = SETTINGS
            .permission(name)
            .or_else(|| {
                let known = PRESETS.iter().find(|(known, _)| *known == name);
                known.map(|(_, text)| *text)
            })
            .unwrap_or(name);
        text.split([',', ';']).next().unwrap_or_default().into()
    };
    let words: Vec<String> = names.into_iter().map(describe).collect();
    words.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grants(presets: &[&str], folders: &[&str]) -> Grants {
        let owned = |names: &[&str]| names.iter().map(|&name| name.to_owned()).collect();
        Grants {
            presets: owned(presets),
            folders: owned(folders),
        }
    }

    #[test]
    fn changes_by_name() {
        let old = grants(&["wayland", "secrets", "odd"], &["Downloads"]);
        let given =
            |names: &[&str]| -> Vec<String> { names.iter().map(|&name| name.to_owned()).collect() };
        assert_eq!(
            old.changed(
                &given(&["Webcam", "music"]),
                &given(&["downloads", "secrets", "usb"])
            ),
            Ok(grants(&["wayland", "odd", "webcam"], &["Music"]))
        );
        assert_eq!(
            old.changed(&given(&["nonsense"]), &[]),
            Err("nonsense".into())
        );
    }

    #[test]
    fn private_ones_first() {
        let names: Vec<String> = all_permissions(&grants(&["odd"], &["Games"]))
            .into_iter()
            .map(|one| one.name)
            .collect();
        assert_eq!(
            names[..8],
            [
                "webcam",
                "microphone",
                "network",
                "usb",
                "bluetooth",
                "x11",
                "secrets",
                "odd"
            ]
        );
        assert_eq!(
            names[8..15],
            [
                "Downloads",
                "Documents",
                "Pictures",
                "Videos",
                "Music",
                "Games",
                "wayland"
            ]
        );
    }

    #[test]
    fn in_words() {
        assert_eq!(
            describe_permissions(["gpu", "network", "Music", "secrets", "odd"]),
            "graphics acceleration, internet, your Music folder, saved passwords, odd"
        );
        assert_eq!(
            describe_reach(&grants(&["wayland", "usb"], &["Music"])),
            ["USB devices", "your Music folder"]
        );
    }
}
