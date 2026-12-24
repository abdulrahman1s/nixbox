//! What removed apps leave behind.

use std::collections::{BTreeSet, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::{fs, io};

use crate::changes::history;
use crate::config::{SETTINGS, paths};
use crate::nix::cleanup::scan;
use crate::nix::generations::SystemPaths;
use crate::structures::{CleanupItem, CleanupKind, HistoryEntry, HistoryKind, StorePaths};
use crate::utils::{normalize, process, resolve};

/// Below the home folder, and never the home folder itself.
pub(super) fn is_own_folder(folder: &Path, home: &Path) -> bool {
    let (real, home) = (resolve(folder), resolve(home));
    folder.symlink_metadata().is_ok_and(|about| about.is_dir())
        && real.starts_with(&home)
        && real != home
}

/// What one system needs and another does not.
pub fn find_lost_paths(old: &Path, new: &Path) -> StorePaths {
    let kept = scan::closure(new);
    let lost: BTreeSet<String> = scan::closure(old)
        .into_iter()
        .filter(|path| !kept.contains(path))
        .collect();
    if lost.is_empty() {
        return StorePaths::new();
    }
    let known = scan::fetch_path_info(Some(&lost.into_iter().collect::<Vec<_>>().join("\n")))
        .unwrap_or_default();
    known
        .into_iter()
        .filter_map(|(path, about)| Some((path, about?.nar_size)))
        .collect()
}

/// An Item that frees store paths: the system versions that still hold them.
/// Also whether a system that is in use does so too.
pub fn find_holders(paths: &StorePaths) -> (CleanupItem, bool) {
    find_holders_in(paths, &SystemPaths::default(), &scan::closure)
}

fn find_holders_in(
    paths: &StorePaths,
    place: &SystemPaths,
    closure: &(dyn Fn(&Path) -> HashSet<String> + Sync),
) -> (CleanupItem, bool) {
    let big: Vec<&String> = paths
        .iter()
        .filter(|(_, size)| **size >= 1_000_000)
        .map(|(path, _)| path)
        .collect();
    let (links, used) = (place.versions(), place.used());
    let systems: Vec<PathBuf> = links
        .iter()
        .map(|(_, link)| resolve(link))
        .chain(used.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let holds = process::parallel_map(&systems, 6, |system| {
        let closure = closure(system);
        big.iter().any(|path| closure.contains(*path))
    });
    let holds: Vec<&PathBuf> = systems
        .iter()
        .zip(holds)
        .filter(|(_, holds)| *holds)
        .map(|(system, _)| system)
        .collect();
    let mut item = CleanupItem::new(CleanupKind::Holding, "Space of the removed app", "", "");
    item.size = Some(paths.values().sum());
    let old = links
        .iter()
        .map(|(number, link)| (number, resolve(link)))
        .filter(|(_, system)| holds.contains(&system) && !used.contains(system));
    item.versions = old.map(|(number, _)| *number).collect();
    (item, used.iter().any(|system| holds.contains(&system)))
}

/// The space of removed apps that older system versions still hold.
/// `old_generations` alone would keep the newest of those.
pub(super) fn find_removed_apps(events: &[HistoryEntry]) -> Option<CleanupItem> {
    let (mut lost, taken_back) = (StorePaths::new(), history::undone(events));
    for event in events.iter().filter(|event| {
        event.kind == HistoryKind::Remove && !taken_back.contains(&event.time.to_bits())
    }) {
        if !event.before.is_empty()
            && Path::new(&event.before).exists()
            && Path::new(&event.after).exists()
        {
            lost.extend(find_lost_paths(
                Path::new(&event.before),
                Path::new(&event.after),
            ));
        }
    }
    if lost.is_empty() {
        return None;
    }
    let now = scan::closure(&resolve(&paths::system_profile()));
    lost.retain(|path, _| !now.contains(path) && Path::new(path).exists());
    if lost.values().sum::<u64>() < 1_000_000 {
        return None;
    }
    let (mut item, running) = find_holders(&lost);
    if !running && item.versions.is_empty() {
        return None; // already among the unused packages
    }
    let count = item.versions.len();
    item.title = "Removed apps".into();
    item.about = "Apps you removed; older system versions still contain them".into();
    item.warning = format!(
        "This deletes the {count} older system versions that contain them, so you can no longer go back to those or undo the removal, and every unused package."
    );
    item.detail = if count > 0 {
        format!("In {count} older versions")
    } else {
        String::new()
    };
    item.later = if running {
        "After a restart".into()
    } else {
        String::new()
    };
    Some(item)
}

/// Folders an app may have left in the home folder, and their bytes. Only those
/// that carry exactly its name; the user still picks. `exact`: folders it says
/// are its own.
pub fn find_leftovers(names: &[String], exact: &[String], home: &Path) -> Vec<(PathBuf, u64)> {
    let wanted: HashSet<String> = names
        .iter()
        .map(|name| normalize(name))
        .filter(|name| name.len() > 2)
        .collect();
    let mut found: BTreeSet<PathBuf> = exact.iter().map(|name| home.join(name)).collect();
    let inside = |folder: &Path| {
        fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| {
                (
                    entry.path(),
                    entry.file_name().to_string_lossy().into_owned(),
                )
            })
    };
    for place in [".config", ".local/share", ".local/state", ".cache"] {
        let is_its = |name: &str| {
            wanted.contains(&normalize(name))
                || name
                    .split('.')
                    .any(|part| wanted.contains(&normalize(part)))
        };
        found.extend(
            inside(&home.join(place))
                .filter(|(_, name)| is_its(name))
                .map(|(path, _)| path),
        );
    }
    found.extend(
        inside(home)
            .filter(|(_, name)| name.starts_with('.') && wanted.contains(&normalize(name)))
            .map(|(path, _)| path),
    );
    found
        .into_iter()
        .filter(|folder| is_own_folder(folder, home))
        .map(|folder| (scan::tree_size(&folder), folder))
        .map(|(size, folder)| (folder, size))
        .collect()
}

/// Delete folders of the home folder, with the copy that survives a restart
/// where the home folder is emptied at boot (`persistRoot`).
pub fn delete_folders(chosen: &[PathBuf]) -> io::Result<()> {
    delete_folders_in(
        chosen,
        SETTINGS
            .persist_root
            .as_deref()
            .filter(|root| !root.is_empty())
            .map(Path::new),
    )
}

fn delete_folders_in(chosen: &[PathBuf], persist: Option<&Path>) -> io::Result<()> {
    for folder in chosen {
        let copy = persist.map(|root| root.join(folder.strip_prefix("/").unwrap_or(folder)));
        for path in std::iter::once(folder.clone()).chain(copy) {
            if path.symlink_metadata().is_ok_and(|about| about.is_dir()) {
                empty_folder(&path)?;
                let _ = fs::remove_dir(&path); // a mount of the persistent copy stays
            }
        }
    }
    Ok(())
}

pub(super) fn empty_folder(folder: &Path) -> io::Result<()> {
    /// Go marks its module cache read-only.
    fn unlock(folder: &Path) -> io::Result<()> {
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                unlock(&entry.path())?;
            }
        }
        Ok(())
    }
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            unlock(&entry.path())?;
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {

    use std::os::unix::fs::symlink;

    use super::super::scan::tests::{home, place, versions};
    use super::*;

    #[test]
    fn the_home_folder_is_never_left_over() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(home.path().join("tool")).unwrap();
        let exact = ["", ".", "tool"].map(str::to_owned);
        let found = find_leftovers(&[], &exact, home.path());
        let folders: Vec<_> = found.into_iter().map(|(folder, _)| folder).collect();
        assert_eq!(folders, [home.path().join("tool")]);
    }

    #[test]
    fn a_folder_is_emptied_and_stays() {
        let home = home();
        fs::create_dir_all(home.path().join("mod/deep")).unwrap();
        fs::write(home.path().join("mod/deep/file"), "x").unwrap();
        for folder in ["mod/deep", "mod"] {
            fs::set_permissions(home.path().join(folder), fs::Permissions::from_mode(0o500))
                .unwrap(); // as Go does
        }
        empty_folder(home.path()).unwrap();
        assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
    }

    #[test]
    fn what_an_app_leaves() {
        let home = home();
        for name in [
            ".config/Hex-Tool",
            ".local/share/org.hex.HexTool",
            ".config/hex-tools",
            ".hextool",
            ".cache/other",
            ".local/state",
        ] {
            fs::create_dir_all(home.path().join(name)).unwrap();
        }
        symlink(
            home.path().join(".cache"),
            home.path().join(".local/state/hextool"),
        )
        .unwrap();
        let found = find_leftovers(
            &["hex-tool".into()],
            &[".local/share/own".into(), ".cache/other".into()],
            home.path(),
        );
        let names: Vec<String> = found
            .iter()
            .map(|(folder, _)| {
                folder
                    .strip_prefix(home.path())
                    .unwrap()
                    .to_string_lossy()
                    .into()
            })
            .collect();
        assert_eq!(
            names,
            [
                ".cache/other",
                ".config/Hex-Tool",
                ".hextool",
                ".local/share/org.hex.HexTool"
            ]
        );

        let (gone, persist) = (home.path().join(".hextool"), home.path().join("persist"));
        let kept = persist.join(gone.strip_prefix("/").unwrap());
        fs::create_dir_all(&kept).unwrap();
        delete_folders_in(std::slice::from_ref(&gone), Some(&persist)).unwrap();
        assert!(!kept.exists() && !gone.exists() && home.path().join(".config/Hex-Tool").exists());
    }

    #[test]
    fn versions_that_hold_a_removed_app() {
        let folder = tempfile::tempdir().unwrap();
        versions(folder.path(), 4);
        let closure = |path: &Path| -> HashSet<String> {
            let needs: &[&str] = match path.file_name().unwrap().to_str().unwrap() {
                "v1" => &["/app"],
                "v2" => &["/app", "/x"],
                _ => &["/x"],
            };
            needs.iter().map(|&path| path.to_owned()).collect()
        };
        let paths = StorePaths::from([("/app".into(), 5_000_000), ("/small".into(), 10)]);
        let (item, running) = find_holders_in(&paths, &place(folder.path(), "v4", "v4"), &closure);
        assert_eq!(
            (item.versions, item.size, running),
            (vec![1, 2], Some(5_000_010), false)
        );
        let (item, running) = find_holders_in(&paths, &place(folder.path(), "v4", "v2"), &closure);
        assert_eq!((item.versions, running), (vec![1], true));
    }
}
