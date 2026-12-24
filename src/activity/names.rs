//! Which app a window or a control group belongs to.

use std::path::{Path, PathBuf};

use gtk::gio::{self, prelude::*};

use crate::settings::SETTINGS;
use crate::sources;
use crate::text::{captures, group, regex};

/// How an app got its control group.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Origin {
    /// Our launcher made it, for this start alone.
    Sandbox,
    /// The service of an app that runs as its own user.
    OwnUser,
    /// A program without a sandbox, known by its window.
    Window,
}

/// The id of the installed app with this window or sandbox name.
pub fn app_called(name: &str) -> Option<String> {
    let wanted = name.to_lowercase();
    let same = |other: &str| other.to_lowercase() == wanted;
    if let Some((id, _)) = SETTINGS.activity.iter().flat_map(|activity| &activity.apps).find(|(id, about)| same(id) || about.name.as_deref().is_some_and(same)) {
        return Some(id.clone());
    }
    sources::apps()
        .iter()
        .find(|app| same(&app.id) || same(&app.name) || app.icon.as_deref().is_some_and(same) || app.aliases.iter().any(|alias| same(alias)))
        .map(|app| app.id.clone())
}

/// The sandboxed app whose control group this is, or is in.
pub fn sandbox_of(path: &Path) -> Option<(String, Origin, PathBuf)> {
    path.ancestors().find_map(|part| {
        let name = part.file_name()?.to_str()?;
        if let Some(found) = captures(regex!(r"\Aapp-nixbox-(.+)-\d+\.scope\z"), name) {
            return Some((group(&found, 1).into(), Origin::Sandbox, part.into()));
        }
        let found = captures(regex!(r"\Asandboxed-(.+?)@.*\.service\z"), name)?;
        Some((app_called(group(&found, 1)).unwrap_or_else(|| group(&found, 1).into()), Origin::OwnUser, part.into()))
    })
}

/// How an app is called: ours by its app.json, others by their desktop entry.
pub fn shown_name(app: &str) -> String {
    sources::by_id(app).map(|found| found.name.clone()).or_else(|| desktop_entry(app).map(|entry| entry.name().into())).unwrap_or_else(|| app.into())
}

pub fn desktop_entry(app: &str) -> Option<gio::AppInfo> {
    let wanted = format!("{app}.desktop").to_lowercase();
    gio::AppInfo::all().into_iter().find(|entry| entry.id().is_some_and(|id| id.to_lowercase() == wanted))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_of_sandboxes() {
        let base = Path::new("/sys/fs/cgroup/user.slice/app.slice");
        let (app, origin, path) = sandbox_of(&base.join("app-nixbox-orca-slicer-4242.scope/inside")).unwrap();
        assert_eq!((app.as_str(), origin, path), ("orca-slicer", Origin::Sandbox, base.join("app-nixbox-orca-slicer-4242.scope")));
        assert_eq!(sandbox_of(Path::new("/sys/fs/cgroup/sandboxed.slice/sandboxed-unknown-one@0-1-2_3-1000.service")).unwrap().0, "unknown-one");
        assert!(sandbox_of(&base.join("app-niri-sh-16310.scope")).is_none());
    }
}
