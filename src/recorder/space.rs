//! How much disk space each app takes.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::utils::json;
use crate::utils::now;
use crate::utils::process::run;
use crate::{config::SETTINGS, database::ActivityDatabase, structures::Space, utils::day_of};

/// Once a day: how much room each app takes, and what is too old to keep.
pub fn measure(state: &Path) -> rusqlite::Result<()> {
    let database = ActivityDatabase::connect(state)?;
    let (now, settings) = (now(), SETTINGS.activity.clone().unwrap_or_default());
    let today = day_of(now);
    if database.fetch_memo("space").as_deref() == Some(&today) {
        return Ok(());
    }
    let programs = installed()
        .map(|(system, packages)| {
            freed(
                &system,
                &packages,
                settings.apps.values().map(|app| app.package.as_str()),
            )
        })
        .unwrap_or_default();
    for (id, app) in &settings.apps {
        let program = programs.get(app.package.as_str()).copied();
        database.insert_space(
            &today,
            &Space {
                app: id.clone(),
                program,
                data: data_size(&app.data),
            },
        )?;
    }
    database.delete_older_than(settings.keep_days, now)?;
    database.update_memo("space", &today)
}

#[derive(Default)]
pub struct Package {
    size: f64,
    uses: Vec<String>,
}

/// The system and all its packages.
pub fn installed() -> Option<(String, HashMap<String, Package>)> {
    let system = fs::canonicalize("/run/current-system")
        .ok()?
        .to_str()?
        .to_owned();
    let words = [
        "path-info",
        "--extra-experimental-features",
        "nix-command",
        "--json",
        "--json-format",
        "1",
        "--recursive",
        &system,
    ];
    let raw: Value = serde_json::from_str(&run(Command::new("nix").args(words)).ok()?.out).ok()?;
    let packages = raw.as_object()?.iter().map(|(path, about)| {
        (
            path.clone(),
            Package {
                size: about["narSize"].as_f64().unwrap_or(0.0),
                uses: json::texts(about, "references"),
            },
        )
    });
    let packages = packages.collect();
    Some((system, packages))
}

pub fn reached<'a>(system: &'a str, packages: &'a HashMap<String, Package>, without: &str) -> f64 {
    let (mut seen, mut waiting, mut total) = (HashSet::from([system]), vec![system], 0.0);
    while let Some(package) = waiting.pop().and_then(|path| packages.get(path)) {
        total += package.size;
        waiting.extend(
            package
                .uses
                .iter()
                .map(String::as_str)
                .filter(|path| *path != without && seen.insert(path)),
        );
    }
    total
}

/// By package: the bytes that would be free without it. What it shares with
/// others is not its own.
pub fn freed<'a>(
    system: &str,
    packages: &HashMap<String, Package>,
    apps: impl Iterator<Item = &'a str>,
) -> HashMap<&'a str, f64> {
    let all = reached(system, packages, "");
    apps.filter(|app| packages.contains_key(*app))
        .map(|app| (app, all - reached(system, packages, app)))
        .collect()
}

/// Bytes in folders and files of the home folder; None when one may not be read.
pub fn data_size(places: &[String]) -> Option<f64> {
    let home = std::env::home_dir()?;
    // Where a home folder is emptied at boot, these can be links.
    let mut waiting: Vec<PathBuf> = places
        .iter()
        .filter_map(|place| fs::canonicalize(home.join(place.trim_start_matches('/'))).ok())
        .collect();
    let (mut seen, mut total) = (HashSet::new(), 0.0);
    while let Some(place) = waiting.pop() {
        let Ok(about) = fs::symlink_metadata(&place) else {
            continue;
        }; // gone meanwhile
        if !seen.insert((about.dev(), about.ino())) {
            continue;
        }
        total += about.blocks() as f64 * 512.0;
        if about.is_dir() {
            match fs::read_dir(&place) {
                Ok(inside) => waiting.extend(inside.flatten().map(|entry| entry.path())),
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return None,
                Err(_) => (),
            }
        }
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_of_packages() {
        let package = |size: f64, uses: &[&str]| Package {
            size,
            uses: uses.iter().map(|name| (*name).to_owned()).collect(),
        };
        let packages = HashMap::from([
            ("system".to_owned(), package(1.0, &["one", "two", "system"])),
            ("one".to_owned(), package(10.0, &["shared", "own"])),
            ("two".to_owned(), package(20.0, &["shared"])),
            ("shared".to_owned(), package(100.0, &[])),
            ("own".to_owned(), package(5.0, &[])),
        ]);
        assert_eq!(
            freed("system", &packages, ["one", "two", "gone"].into_iter()),
            HashMap::from([("one", 15.0), ("two", 20.0)])
        );
    }
}
