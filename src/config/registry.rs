//! The apps that are known: those of the settings, and those of added-apps.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use super::SETTINGS;
use crate::structures::App;

static APPS: LazyLock<RwLock<Vec<Arc<App>>>> = LazyLock::new(|| RwLock::new(configured()));

pub fn local_pins() -> &'static str {
    &SETTINGS.pins
}

/// The same file as the local one when there is only one.
pub fn shared_pins() -> &'static str {
    SETTINGS
        .shared_pins
        .as_deref()
        .filter(|file| !file.is_empty())
        .unwrap_or(local_pins())
}

pub fn pin_files() -> Vec<&'static str> {
    if shared_pins() == local_pins() {
        vec![local_pins()]
    } else {
        vec![shared_pins(), local_pins()]
    }
}

pub fn added_folder() -> &'static str {
    &SETTINGS.added_apps
}

fn configured() -> Vec<Arc<App>> {
    let define = |info| match App::from_definition(info) {
        Ok(app) => Arc::new(app),
        Err(error) => {
            log::error!("{error}");
            std::process::exit(1)
        }
    };
    SETTINGS.apps.iter().map(define).collect()
}

pub fn apps() -> Vec<Arc<App>> {
    APPS.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// The apps of a checkout's added-apps folder. Nix reports what is wrong with
/// one that cannot be read.
fn find_added(repo: &Path) -> Vec<App> {
    let read = |folder: &PathBuf| {
        let text = std::fs::read_to_string(folder.join("app.json")).ok()?;
        let info = serde_json::from_str(&text).ok()?;
        App::from_added(folder.file_name()?.to_str()?, &info).ok()
    };
    let Ok(entries) = std::fs::read_dir(repo.join(added_folder())) else {
        return Vec::new();
    };
    let mut folders: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    folders.sort();
    folders.iter().filter_map(read).collect()
}

/// Bring the known apps in line with the added-apps folder of a checkout.
pub fn register(repo: &Path) {
    let mut found = find_added(repo);
    let mut apps = APPS.write().unwrap_or_else(PoisonError::into_inner);
    apps.retain(|app| !app.added || found.contains(app));
    for app in apps.iter_mut().filter(|app| app.added) {
        if let Some(place) = found.iter().position(|other| other == app.as_ref()) {
            *app = Arc::new(found.remove(place));
        }
    }
    found.retain(|app| !apps.iter().any(|known| known.as_ref() == app));
    apps.extend(found.into_iter().map(Arc::new));
}

/// The app with this id, name or other name.
pub fn find(name: &str) -> Option<Arc<App>> {
    let name = name.to_lowercase();
    apps().into_iter().find(|app| {
        app.id == name || app.name.to_lowercase() == name || app.aliases.contains(&name)
    })
}

pub fn find_by_id(id: &str) -> Option<Arc<App>> {
    apps().into_iter().find(|app| app.id == id)
}

/// The app that a package of nixpkgs already is.
pub fn find_attribute(attribute: &str) -> Option<Arc<App>> {
    apps()
        .into_iter()
        .find(|app| app.unpinned() && app.attribute == attribute)
}

#[cfg(test)]
pub mod tests {
    use std::sync::{Mutex, MutexGuard};

    use super::*;

    pub struct Exclusive(#[allow(dead_code)] MutexGuard<'static, ()>);

    impl Drop for Exclusive {
        fn drop(&mut self) {
            register(Path::new("/nonexistent"));
        }
    }

    /// Tests that add apps to the known ones take turns.
    pub fn exclusive() -> Exclusive {
        static LOCK: Mutex<()> = Mutex::new(());
        Exclusive(LOCK.lock().unwrap_or_else(PoisonError::into_inner))
    }

    #[test]
    fn names() {
        assert_eq!(find("Brave").unwrap().id, "brave-origin");
        assert!(find("blender").is_none());
    }
}
