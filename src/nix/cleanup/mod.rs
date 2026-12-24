//! What can be cleaned, how much it frees, and the cleaning itself.

pub mod job;
pub mod leftovers;

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::changes::history;
use crate::config::paths;
use crate::nix::cleanup::leftovers::{is_own, removed_apps};
use crate::nix::generations;
use crate::nix::generations::Place;
use crate::util::files::resolved;
use crate::util::process::side_by_side;
use crate::util::text::{end, thousands};
use crate::util::{files, process};

const BIN: &str = "/run/current-system/sw/bin";

pub const KEEP_GENERATIONS: usize = 5;

const DEV_CACHES: [&str; 13] = [
    ".npm",
    ".cargo/registry",
    ".cargo/git",
    ".bun/install/cache",
    ".cache/pip",
    ".cache/uv",
    ".cache/pypoetry",
    "go/pkg/mod",
    ".cache/go-build",
    ".gradle/caches",
    ".local/share/pnpm/store",
    ".cache/yarn",
    ".yarn/berry/cache",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum What {
    /// Older versions that still hold a removed app.
    Holding,
    Store,
    /// All old versions.
    Generations,
    /// Versions picked by hand.
    Versions,
    NixCache,
    Dev,
    Own,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub what: What,
    pub title: String,
    pub about: String,
    /// What the user agrees to.
    pub warning: String,
    /// Bytes, None when it cannot be told beforehand.
    pub size: Option<u64>,
    pub detail: String,
    /// Numbers of system versions.
    pub versions: Vec<u32>,
    pub folders: Vec<PathBuf>,
    /// Packages.
    pub count: u64,
    /// Why it cannot be cleaned yet.
    pub later: String,
}

impl Item {
    pub fn new(what: What, title: &str, about: &str, warning: &str) -> Self {
        Item {
            what,
            title: title.into(),
            about: about.into(),
            warning: warning.into(),
            size: None,
            detail: String::new(),
            versions: Vec::new(),
            folders: Vec::new(),
            count: 0,
            later: String::new(),
        }
    }

    pub fn empty(&self) -> bool {
        self.size.is_none_or(|size| size == 0) && self.versions.is_empty() && self.folders.is_empty() && self.later.is_empty()
    }
}

fn tree_size(folder: &Path) -> u64 {
    let done = process::run(Command::new("du").args(["-sx", "-B1", "--"]).arg(folder)).unwrap_or_default();
    done.out.split_whitespace().next().and_then(|size| size.parse().ok()).unwrap_or(0)
}

/// What a cleanup keeps: the roots, all they refer to, and the derivation each
/// kept package was built from (Nix's keep-derivations).
const UNUSED: &str = "
WITH RECURSIVE live(id) AS (
  SELECT id FROM ValidPaths WHERE path IN (SELECT value FROM json_each(?))
  UNION SELECT reference FROM live JOIN Refs ON referrer = live.id
  UNION SELECT made.id FROM live JOIN ValidPaths kept ON kept.id = live.id JOIN ValidPaths made ON made.path = kept.deriver)
SELECT count(*), coalesce(sum(narSize), 0) FROM ValidPaths WHERE id NOT IN (SELECT id FROM live)
";

/// Packages and bytes nothing uses any more. Shared files count twice, so the
/// space really freed can be a little less.
fn dead_size() -> Result<(u64, u64), String> {
    // Nix's own answer takes half a minute, its database less than a second.
    let counted = generations::in_use().ok().and_then(|(roots, database)| count_unused(&roots, &database).ok());
    counted.map_or_else(ask_unused, Ok) // e.g. a database of a newer Nix
}

fn count_unused(roots: &[String], database: &Path) -> rusqlite::Result<(u64, u64)> {
    let counted = generations::open(database)?.query_row(UNUSED, [serde_json::json!(roots).to_string()], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))?;
    Ok((counted.0.max(0) as u64, counted.1.max(0) as u64))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct About {
    nar_size: u64,
}

type Known = BTreeMap<String, Option<About>>;

/// Sizes of store paths, or of all of them.
fn path_info(paths: Option<&str>) -> Result<Known, String> {
    let mut command = Command::new("nix");
    command.args(["path-info", "--extra-experimental-features", "nix-command", "--json", "--json-format", "1", if paths.is_some() { "--stdin" } else { "--all" }]);
    let given = files::given(paths.unwrap_or_default()).map_err(|error| error.to_string())?;
    let output = command.stdin(given).output().map_err(|error| format!("Nix could not be started: {error}"))?;
    if !output.status.success() {
        let reason = process::lossy(output.stderr);
        return Err(if reason.trim().is_empty() { "Nix could not list its packages".into() } else { end(reason.trim(), 1500).into() });
    }
    serde_json::from_slice(&output.stdout).map_err(|error| format!("Nix's list of packages cannot be read: {error}"))
}

fn ask_unused() -> Result<(u64, u64), String> {
    // Asking for every size is quicker than asking for each, and does not stop
    // at leftovers that Nix no longer knows.
    std::thread::scope(|scope| {
        let known = scope.spawn(|| path_info(None));
        let dead = process::run(Command::new("nix-store").args(["--gc", "--print-dead"])).map_err(|error| format!("Nix could not be started: {error}"))?;
        let known = known.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
        if !dead.worked() {
            return Err(end(dead.err.trim(), 1500).to_owned());
        }
        let paths: Vec<&str> = dead.out.lines().filter(|line| line.starts_with("/nix/store/")).collect();
        let size = paths.iter().filter_map(|path| known.get(*path)?.as_ref()).map(|about| about.nar_size).sum();
        Ok((paths.len() as u64, size))
    })
}

/// System versions beyond the newest ones, never one in use.
fn old_generations(place: &Place) -> Vec<u32> {
    let (links, used) = (place.versions(), place.used());
    let old = &links[..links.len().saturating_sub(KEEP_GENERATIONS)];
    old.iter().filter(|(_, link)| !used.contains(&resolved(link))).map(|(number, _)| *number).collect()
}

/// Existing cache folders, never through a link to somewhere else.
fn folders(names: &[&str], home: &Path) -> Vec<PathBuf> {
    names.iter().map(|name| home.join(name)).filter(|folder| is_own(folder, home)).collect()
}

fn closure(path: &Path) -> HashSet<String> {
    let done = process::run(Command::new("nix-store").args(["--query", "--requisites"]).arg(path)).unwrap_or_default();
    done.out.split_whitespace().map(str::to_owned).collect()
}

/// What can be cleaned.
pub fn survey() -> Result<Vec<Item>, String> {
    let (home, state) = (paths::home(), paths::state_path());
    let old = old_generations(&Place::default());
    std::thread::scope(|scope| {
        let unused = scope.spawn(dead_size);
        let removed = scope.spawn(|| removed_apps(&history::load(&state)));
        // None when unknown.
        let old_size = scope.spawn(|| generations::measured().ok().map(|usage| usage.freed(&old).1));
        let mut items = items(&home, &state);
        let (count, size) = unused.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
        let mut store = Item::new(
            What::Store,
            "Unused Nix packages",
            "Left over from updates and builds; no installed version uses them",
            "This deletes packages that no kept system version uses. Building something again may download them again.",
        );
        (store.size, store.detail, store.count) = (Some(size), format!("{} packages", thousands(count)), count);
        let mut versions = Item::new(
            What::Generations,
            "Old system versions",
            &format!("Keeps the newest {KEEP_GENERATIONS} and the one that is running"),
            &format!("This deletes {} old system versions, so you can no longer go back to them, and then the packages only they used.", old.len()),
        );
        (versions.size, versions.detail) = (old_size.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)), format!("{} old versions", old.len()));
        versions.versions.clone_from(&old);
        items.splice(0..0, removed.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)).into_iter().chain([store, versions]));
        Ok(items)
    })
}

/// The caches.
fn items(home: &Path, state: &Path) -> Vec<Item> {
    let own: Vec<PathBuf> = ["downloads", "nix", "notes"].map(|name| state.join(name)).into_iter().filter(|folder| folder.is_dir()).collect();
    let caches = |what, title, about, warning, folders: Vec<PathBuf>| {
        let mut item = Item::new(what, title, about, warning);
        let sizes = side_by_side(&folders, 6, |folder| tree_size(folder));
        // Every tool makes an empty one.
        let kept: Vec<(PathBuf, u64)> = folders.into_iter().zip(sizes).filter(|(_, size)| what != What::Dev || *size > 1_000_000).collect();
        item.size = Some(kept.iter().map(|(_, size)| size).sum());
        item.folders = kept.into_iter().map(|(folder, _)| folder).collect();
        item
    };
    let nix = caches(
        What::NixCache,
        "Nix download cache",
        "Copies of sources and evaluation results",
        "The next rebuild is slower, because Nix downloads its sources again.",
        folders(&[".cache/nix"], home),
    );
    let mut dev = caches(
        What::Dev,
        "Developer caches",
        "npm, Cargo, Bun, pip, uv, Go, Gradle, pnpm and Yarn",
        "Package managers download these again when a project needs them. Projects and installed tools are not touched.",
        folders(&DEV_CACHES, home),
    );
    dev.detail = dev.folders.iter().filter_map(|folder| Some(folder.strip_prefix(home).ok()?.to_string_lossy())).collect::<Vec<_>>().join(", ");
    let own = caches(What::Own, "Nixbox files", "Unfinished downloads and saved release notes", "Unfinished downloads start over the next time.", own);
    vec![nix, dev, own]
}

#[cfg(test)]
pub(super) mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::time::Duration;

    use super::*;
    use crate::nix::generations::tests as other;
    use crate::util::process::which;

    pub(super) fn home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(home.path().join(".npm")).unwrap();
        fs::write(home.path().join(".npm/file"), vec![b'x'; 2_000_000]).unwrap();
        home
    }

    #[test]
    fn caches() {
        let home = home();
        let [nix, dev, own] = &items(home.path(), &home.path().join("state"))[..] else { panic!() };
        assert_eq!((&dev.folders, dev.detail.as_str()), (&vec![home.path().join(".npm")], ".npm"));
        assert!(dev.size.unwrap() >= 2_000_000 && nix.empty() && own.empty());
    }

    #[test]
    fn unused_packages() {
        // Kept: roots, what they use, and the derivations of kept packages.
        let home = home();
        let database = home.path().join("db.sqlite");
        // a is a root and uses b, built by c, which needs d. e uses a.
        let paths = [("a", 10, None), ("b", 100, Some("c")), ("c", 1000, None), ("d", 10_000, None), ("e", 100_000, None), ("f", 1_000_000, None)];
        other::store(&database, &paths, &[("a", "a"), ("a", "b"), ("c", "d"), ("e", "a")]);
        assert_eq!(count_unused(&["a".into(), "gone".into()], &database), Ok((2, 1_100_000)));
        assert!(count_unused(&[], &home.path().join("none")).is_err());
    }

    #[test]
    fn links_are_not_followed() {
        let (home, outside) = (home(), tempfile::tempdir().unwrap());
        symlink(outside.path(), home.path().join(".cargo")).unwrap();
        fs::create_dir(outside.path().join("registry")).unwrap();
        assert_eq!(folders(&[".npm", ".cargo", ".cargo/registry", "missing"], home.path()), [home.path().join(".npm")]);
    }

    /// Versions 1 to `count`, the newest installed.
    pub(super) fn versions(root: &Path, count: u32) {
        for number in 1..=count {
            fs::create_dir(root.join(format!("v{number}"))).unwrap();
            symlink(root.join(format!("v{number}")), root.join(format!("system-{number}-link"))).unwrap();
        }
        symlink(root.join(format!("v{count}")), root.join("system")).unwrap();
    }

    pub(super) fn place(root: &Path, running: &str, booted: &str) -> Place {
        Place { profile: root.join("system"), running: root.join(running), booted: root.join(booted) }
    }

    #[test]
    fn versions_in_use_stay() {
        let folder = tempfile::tempdir().unwrap();
        versions(folder.path(), 12);
        assert_eq!(old_generations(&place(folder.path(), "v3", "v5")), [1, 2, 4, 6, 7]);
    }
}
