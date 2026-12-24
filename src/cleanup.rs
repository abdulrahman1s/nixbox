//! What can be cleaned, how much it frees, and the cleaning itself.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::time::Instant;

use serde::Deserialize;

use crate::engine::{self, DISMISSED, PKEXEC, REFUSED, ROOT_ENV, free_space, resolved};
use crate::generations::{self, Place};
use crate::process::{self, lines, side_by_side};
use crate::settings::SETTINGS;
use crate::text::{end, key, thousands};
use crate::{history, hold};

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
    let given = engine::given(paths.unwrap_or_default()).map_err(|error| error.to_string())?;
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

fn is_own(folder: &Path, home: &Path) -> bool {
    folder.symlink_metadata().is_ok_and(|about| about.is_dir()) && resolved(folder).starts_with(resolved(home))
}

fn closure(path: &Path) -> HashSet<String> {
    let done = process::run(Command::new("nix-store").args(["--query", "--requisites"]).arg(path)).unwrap_or_default();
    done.out.split_whitespace().map(str::to_owned).collect()
}

/// Store paths and their bytes.
pub type Paths = BTreeMap<String, u64>;

/// What one system needs and another does not.
pub fn lost_paths(old: &Path, new: &Path) -> Paths {
    let kept = closure(new);
    let lost: BTreeSet<String> = closure(old).into_iter().filter(|path| !kept.contains(path)).collect();
    if lost.is_empty() {
        return Paths::new();
    }
    let known = path_info(Some(&lost.into_iter().collect::<Vec<_>>().join("\n"))).unwrap_or_default();
    known.into_iter().filter_map(|(path, about)| Some((path, about?.nar_size))).collect()
}

/// An Item that frees store paths: the system versions that still hold them.
/// Also whether a system that is in use does so too.
pub fn holding(paths: &Paths) -> (Item, bool) {
    holding_in(paths, &Place::default(), &closure)
}

fn holding_in(paths: &Paths, place: &Place, closure: &(dyn Fn(&Path) -> HashSet<String> + Sync)) -> (Item, bool) {
    let big: Vec<&String> = paths.iter().filter(|(_, size)| **size >= 1_000_000).map(|(path, _)| path).collect();
    let (links, used) = (place.versions(), place.used());
    let systems: Vec<PathBuf> = links.iter().map(|(_, link)| resolved(link)).chain(used.iter().cloned()).collect::<BTreeSet<_>>().into_iter().collect();
    let holds = side_by_side(&systems, 6, |system| {
        let closure = closure(system);
        big.iter().any(|path| closure.contains(*path))
    });
    let holds: Vec<&PathBuf> = systems.iter().zip(holds).filter(|(_, holds)| *holds).map(|(system, _)| system).collect();
    let mut item = Item::new(What::Holding, "Space of the removed app", "", "");
    item.size = Some(paths.values().sum());
    let old = links.iter().map(|(number, link)| (number, resolved(link))).filter(|(_, system)| holds.contains(&system) && !used.contains(system));
    item.versions = old.map(|(number, _)| *number).collect();
    (item, used.iter().any(|system| holds.contains(&system)))
}

/// The space of removed apps that older system versions still hold.
/// `old_generations` alone would keep the newest of those.
fn removed_apps(events: &[history::Event]) -> Option<Item> {
    let (mut lost, taken_back) = (Paths::new(), history::undone(events));
    for event in events.iter().filter(|event| event.kind == history::Kind::Remove && !taken_back.contains(&event.time.to_bits())) {
        if !event.before.is_empty() && Path::new(&event.before).exists() && Path::new(&event.after).exists() {
            lost.extend(lost_paths(Path::new(&event.before), Path::new(&event.after)));
        }
    }
    if lost.is_empty() {
        return None;
    }
    let now = closure(&resolved(&engine::system_profile()));
    lost.retain(|path, _| !now.contains(path) && Path::new(path).exists());
    if lost.values().sum::<u64>() < 1_000_000 {
        return None;
    }
    let (mut item, running) = holding(&lost);
    if !running && item.versions.is_empty() {
        return None; // already among the unused packages
    }
    let count = item.versions.len();
    item.title = "Removed apps".into();
    item.about = "Apps you removed; older system versions still contain them".into();
    item.warning =
        format!("This deletes the {count} older system versions that contain them, so you can no longer go back to those or undo the removal, and every unused package.");
    item.detail = if count > 0 { format!("In {count} older versions") } else { String::new() };
    item.later = if running { "After a restart".into() } else { String::new() };
    Some(item)
}

/// Folders an app may have left in the home folder, and their bytes. Only those
/// that carry exactly its name; the user still picks. `exact`: folders it says
/// are its own.
pub fn leftovers(names: &[String], exact: &[String], home: &Path) -> Vec<(PathBuf, u64)> {
    let wanted: HashSet<String> = names.iter().map(|name| key(name)).filter(|name| name.len() > 2).collect();
    let mut found: BTreeSet<PathBuf> = exact.iter().map(|name| home.join(name)).collect();
    let inside = |folder: &Path| fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| (entry.path(), entry.file_name().to_string_lossy().into_owned()));
    for place in [".config", ".local/share", ".local/state", ".cache"] {
        let is_its = |name: &str| wanted.contains(&key(name)) || name.split('.').any(|part| wanted.contains(&key(part)));
        found.extend(inside(&home.join(place)).filter(|(_, name)| is_its(name)).map(|(path, _)| path));
    }
    found.extend(inside(home).filter(|(_, name)| name.starts_with('.') && wanted.contains(&key(name))).map(|(path, _)| path));
    found.into_iter().filter(|folder| is_own(folder, home)).map(|folder| (tree_size(&folder), folder)).map(|(size, folder)| (folder, size)).collect()
}

/// Delete folders of the home folder, with the copy that survives a restart
/// where the home folder is emptied at boot (`persistRoot`).
pub fn delete_folders(chosen: &[PathBuf]) -> io::Result<()> {
    delete_with(chosen, SETTINGS.persist_root.as_deref().filter(|root| !root.is_empty()).map(Path::new))
}

fn delete_with(chosen: &[PathBuf], persist: Option<&Path>) -> io::Result<()> {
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

/// What can be cleaned.
pub fn survey() -> Result<Vec<Item>, String> {
    let (home, state) = (engine::home(), engine::state_path());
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

fn empty_folder(folder: &Path) -> io::Result<()> {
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

// ── Cleaning ─────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Password,
    Searching,
    Deleting,
    Folders,
}

struct Going {
    deleted: u64,
    phase: Phase,
    /// When the first package was deleted.
    started: Option<Instant>,
    stopped: bool,
    /// Of the command that cleans.
    input: Option<ChildStdin>,
}

/// A running cleanup: how far it is, and a way to stop it.
pub struct Job {
    /// Packages there are to delete, 0 when that is not known.
    pub total: u64,
    before: u64,
    going: Mutex<Going>,
}

fn free() -> u64 {
    free_space(Path::new("/nix")).unwrap_or(0)
}

impl Job {
    pub fn new(total: u64) -> Self {
        Job { total, before: free(), going: Mutex::new(Going { deleted: 0, phase: Phase::Password, started: None, stopped: false, input: None }) }
    }

    pub fn freed(&self) -> u64 {
        free().saturating_sub(self.before)
    }

    pub fn deleted(&self) -> u64 {
        hold(&self.going).deleted
    }

    pub fn phase(&self) -> Phase {
        hold(&self.going).phase
    }

    pub fn stopped(&self) -> bool {
        hold(&self.going).stopped
    }

    pub fn seconds_left(&self) -> Option<f64> {
        let going = hold(&self.going);
        let time = going.started?.elapsed().as_secs_f64();
        (self.total > 0 && time >= 5.0).then(|| self.total.saturating_sub(going.deleted) as f64 * time / going.deleted as f64)
    }

    fn read(&self, line: &str) {
        let mut going = hold(&self.going);
        if line.starts_with("deleting '") {
            going.started.get_or_insert_with(Instant::now);
            going.deleted += 1;
            going.phase = Phase::Deleting;
        } else if going.phase != Phase::Deleting {
            going.phase = Phase::Searching;
        }
    }

    pub fn stop(&self) {
        let mut going = hold(&self.going);
        going.stopped = true;
        going.input = None;
    }
}

/// The command runs as root, out of this program's reach. Closing its input is
/// what stops it; Nix can be interrupted between two packages.
const STOPPABLE: &str = r#"
exec 3<&0
stoppable() {
  "$@" </dev/null & task=$!
  { read -r _ <&3 || true; kill "$task" 2>/dev/null; } & watcher=$!
  code=0; wait "$task" || code=$?
  kill "$watcher" 2>/dev/null || true
  return "$code"
}
"#;

const COLLECT: &str = r#"
stoppable "$1/nix-store" --gc
"#;
/// Boot entries are rewritten before anything is deleted from the store, so the
/// menu never offers a version that is gone.
const REMOVE_GENERATIONS: &str = r#"
bin=$1; shift
"$bin/nix-env" --profile /nix/var/nix/profiles/system --delete-generations "$@"
/nix/var/nix/profiles/system/bin/switch-to-configuration boot
stoppable "$bin/nix-store" --gc
"#;

/// Runs a script as root; false when the password prompt was closed.
type Runner<'a> = &'a dyn Fn(&Job, &str, &[String]) -> Result<bool, String>;

fn privileged(job: &Job, script: &str, words: &[String]) -> Result<bool, String> {
    let command: Vec<&str> = std::iter::once(PKEXEC).chain(ROOT_ENV).collect();
    run_script(job, &command, BIN, script, words)
}

fn run_script(job: &Job, command: &[&str], bin: &str, script: &str, words: &[String]) -> Result<bool, String> {
    let mut command = process::command(command);
    command.arg(format!("{bin}/bash")).args(["-c", &format!("set -eu{STOPPABLE}{script}"), "clean", bin]).args(words);
    let started = command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn();
    let mut child = started.map_err(|error| format!("Nothing was cleaned, because the password step failed: {error}"))?;
    {
        let mut going = hold(&job.going);
        let input = child.stdin.take();
        going.input = input.filter(|_| !going.stopped);
    }
    let mut last: VecDeque<String> = VecDeque::new();
    for line in child.stderr.take().into_iter().flat_map(lines) {
        job.read(&line);
        last.push_back(line);
        if last.len() > 20 {
            last.pop_front();
        }
    }
    let code = child.wait().map(process::code).map_err(|error| error.to_string())?;
    let text = Vec::from(last).join("\n").trim().to_owned();
    match code {
        DISMISSED => Ok(false),
        _ if job.stopped() => Ok(true),
        0 => Ok(true),
        REFUSED => Err(format!("Nothing was cleaned, because the password step failed: {}", if text.is_empty() { "no reason given" } else { &text })),
        _ => Err(if text.is_empty() { "the command failed".into() } else { text }),
    }
}

/// Clean one item. The bytes that came free, or None when not authorised.
pub fn clean(item: &Item, job: &Job) -> Result<Option<u64>, String> {
    clean_with(item, job, &Place::default(), &privileged)
}

fn clean_with(item: &Item, job: &Job, place: &Place, run: Runner) -> Result<Option<u64>, String> {
    // Exactly the versions shown, as long as they are still unused.
    let free: Vec<u32> = match item.what {
        What::Versions => generations::listed(place).iter().filter(|generation| generation.free()).map(|generation| generation.number).collect(),
        What::Generations => old_generations(place),
        What::Holding => {
            let used = place.used();
            place.versions().into_iter().filter(|(_, link)| !used.contains(&resolved(link))).map(|(number, _)| number).collect()
        }
        _ => Vec::new(),
    };
    let still: Vec<String> = item.versions.iter().filter(|number| free.contains(number)).map(u32::to_string).collect();
    let done = match item.what {
        What::Versions if still.is_empty() => return Err("These generations are in use or already gone. Nothing was deleted.".into()),
        What::Versions | What::Generations | What::Holding if !still.is_empty() => run(job, REMOVE_GENERATIONS, &still)?,
        // The space of a removed app can be held by nothing but the store.
        What::Store | What::Holding => run(job, COLLECT, &[])?,
        What::Versions | What::Generations => true,
        What::NixCache | What::Dev | What::Own => {
            hold(&job.going).phase = Phase::Folders;
            for folder in &item.folders {
                empty_folder(folder).map_err(|error| format!("{}: {error}", folder.display()))?;
            }
            true
        }
    };
    Ok(done.then(|| job.freed()))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::os::unix::fs::symlink;
    use std::time::Duration;

    use super::*;
    use crate::generations::tests as other;
    use crate::process::which;

    fn home() -> tempfile::TempDir {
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
    fn versions(root: &Path, count: u32) {
        for number in 1..=count {
            fs::create_dir(root.join(format!("v{number}"))).unwrap();
            symlink(root.join(format!("v{number}")), root.join(format!("system-{number}-link"))).unwrap();
        }
        symlink(root.join(format!("v{count}")), root.join("system")).unwrap();
    }

    fn place(root: &Path, running: &str, booted: &str) -> Place {
        Place { profile: root.join("system"), running: root.join(running), booted: root.join(booted) }
    }

    #[test]
    fn versions_in_use_stay() {
        let folder = tempfile::tempdir().unwrap();
        versions(folder.path(), 12);
        assert_eq!(old_generations(&place(folder.path(), "v3", "v5")), [1, 2, 4, 6, 7]);
    }

    #[test]
    fn a_folder_is_emptied_and_stays() {
        let home = home();
        fs::create_dir_all(home.path().join("mod/deep")).unwrap();
        fs::write(home.path().join("mod/deep/file"), "x").unwrap();
        for folder in ["mod/deep", "mod"] {
            fs::set_permissions(home.path().join(folder), fs::Permissions::from_mode(0o500)).unwrap(); // as Go does
        }
        empty_folder(home.path()).unwrap();
        assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
    }

    #[test]
    fn what_an_app_leaves() {
        let home = home();
        for name in [".config/Hex-Tool", ".local/share/org.hex.HexTool", ".config/hex-tools", ".hextool", ".cache/other", ".local/state"] {
            fs::create_dir_all(home.path().join(name)).unwrap();
        }
        symlink(home.path().join(".cache"), home.path().join(".local/state/hextool")).unwrap();
        let found = leftovers(&["hex-tool".into()], &[".local/share/own".into(), ".cache/other".into()], home.path());
        let names: Vec<String> = found.iter().map(|(folder, _)| folder.strip_prefix(home.path()).unwrap().to_string_lossy().into()).collect();
        assert_eq!(names, [".cache/other", ".config/Hex-Tool", ".hextool", ".local/share/org.hex.HexTool"]);

        let (gone, persist) = (home.path().join(".hextool"), home.path().join("persist"));
        let kept = persist.join(gone.strip_prefix("/").unwrap());
        fs::create_dir_all(&kept).unwrap();
        delete_with(&[gone.clone()], Some(&persist)).unwrap();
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
        let paths = Paths::from([("/app".into(), 5_000_000), ("/small".into(), 10)]);
        let (item, running) = holding_in(&paths, &place(folder.path(), "v4", "v4"), &closure);
        assert_eq!((item.versions, item.size, running), (vec![1, 2], Some(5_000_010), false));
        let (item, running) = holding_in(&paths, &place(folder.path(), "v4", "v2"), &closure);
        assert_eq!((item.versions, running), (vec![1], true));
    }

    #[test]
    fn only_versions_still_free_are_deleted() {
        let case = other::Case::new();
        let mut item = Item::new(What::Versions, "", "", "");
        item.versions = vec![1, 3, 77];
        let ran = RefCell::new(Vec::new());
        let run = |_: &Job, script: &str, words: &[String]| {
            ran.borrow_mut().push((script == REMOVE_GENERATIONS, words.to_vec()));
            Ok(true)
        };
        let place = case.place("v3", "v10");
        clean_with(&item, &Job::new(0), &place, &run).unwrap();
        item.versions = vec![3, 10];
        assert!(clean_with(&item, &Job::new(0), &place, &run).is_err());
        assert_eq!(*ran.borrow(), [(true, vec!["1".to_owned()])]);
    }

    /// Clean the store with a stand-in for nix-store and without root.
    fn run_as_user(tool: &str, stop: bool) -> (Job, Result<bool, String>) {
        let tools = tempfile::tempdir().unwrap();
        let bash = which("bash").unwrap();
        fs::write(tools.path().join("nix-store"), format!("#!{}\n{tool}\n", bash.display())).unwrap();
        fs::set_permissions(tools.path().join("nix-store"), fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&bash, tools.path().join("bash")).unwrap();
        let (env, job) = (which("env").unwrap(), Job::new(3));
        let result = std::thread::scope(|scope| {
            if stop {
                scope.spawn(|| {
                    std::thread::sleep(Duration::from_millis(300));
                    job.stop();
                });
            }
            run_script(&job, &[&env.to_string_lossy()], &tools.path().to_string_lossy(), COLLECT, &[])
        });
        (job, result)
    }

    #[test]
    fn progress() {
        let (job, result) = run_as_user("echo 'finding garbage collector roots...' >&2; echo \"deleting '/nix/store/a'\" >&2; echo \"deleting '/nix/store/b'\" >&2", false);
        assert_eq!((job.deleted(), job.phase(), result), (2, Phase::Deleting, Ok(true)));
    }

    #[test]
    fn stopping() {
        let start = Instant::now();
        let (job, result) = run_as_user("echo \"deleting '/nix/store/a'\" >&2; exec sleep 20", true);
        assert!(start.elapsed() < Duration::from_secs(5));
        assert_eq!((job.deleted(), result), (1, Ok(true)));
    }

    #[test]
    fn the_password_step() {
        // A closed prompt is a no; anything else that fails is said aloud.
        assert_eq!(run_as_user("exit 126", false).1, Ok(false));
        for code in [127, 1] {
            assert!(run_as_user(&format!("echo must be setuid root >&2; exit {code}"), false).1.unwrap_err().contains("setuid"));
        }
        assert_eq!(PKEXEC, "/run/wrappers/bin/pkexec");
    }
}
