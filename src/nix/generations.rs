//! The installed system versions, and what deleting some of them frees.
//!
//! Versions share most of their packages, so sizes cannot be added up: a
//! package comes free once the last version that needs it is gone. Every package
//! therefore gets the set of versions that reach it, as bits.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;
use std::{fs, io};

use rusqlite::{Connection, OpenFlags};

use crate::config::paths;
use crate::structures::Generation;
use crate::utils::{captures, group, lock, process, regex, resolve};

const DATABASE: &str = "/nix/var/nix/db/db.sqlite";

/// The systems of this computer.
#[derive(Debug, Clone)]
pub struct SystemPaths {
    pub profile: PathBuf,
    pub running: PathBuf,
    pub booted: PathBuf,
}

impl Default for SystemPaths {
    fn default() -> Self {
        Self {
            profile: paths::system_profile(),
            running: "/run/current-system".into(),
            booted: "/run/booted-system".into(),
        }
    }
}

impl SystemPaths {
    /// Every system that is in use.
    pub fn used(&self) -> [PathBuf; 3] {
        [&self.profile, &self.running, &self.booted].map(|path| resolve(path))
    }

    /// The links of the system versions, by number.
    pub fn versions(&self) -> Vec<(u32, PathBuf)> {
        let name = self
            .profile
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let folder = fs::read_dir(self.profile.parent().unwrap_or(Path::new("/")));
        let number = |file: &str| {
            file.strip_prefix(&name)?
                .strip_prefix('-')?
                .strip_suffix("-link")?
                .parse()
                .ok()
        };
        let mut found: Vec<(u32, PathBuf)> = folder
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| Some((number(&entry.file_name().to_string_lossy())?, entry.path())))
            .collect();
        found.sort();
        found
    }
}

/// The generations, newest first.
pub fn list(place: &SystemPaths) -> Vec<Generation> {
    let links = place.versions();
    let current = place
        .profile
        .parent()
        .zip(fs::read_link(&place.profile).ok())
        .map(|(folder, link)| folder.join(link));
    let mut found = Vec::new();
    for (number, link) in links.iter().rev() {
        let (path, changed) = (
            resolve(link),
            link.symlink_metadata()
                .and_then(|about| about.modified())
                .ok(),
        );
        found.push(Generation {
            number: *number,
            time: changed
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0.0, |time| time.as_secs_f64()),
            system: system_name(&path),
            kernel: kernel(&path),
            path,
            running: false,
            next: false,
            booted: false,
        });
    }
    // Two versions can be the same system; only the newest of those is it.
    let main = |wanted: &Path| {
        let mut same = found
            .iter()
            .filter(|generation| generation.path == wanted)
            .map(|generation| generation.number);
        let linked = |number: &u32| {
            links
                .iter()
                .any(|(other, link)| other == number && Some(link) == current.as_ref())
        };
        same.clone().find(linked).or_else(|| same.next())
    };
    let [next, running, booted] = place.used().map(|path| main(&path));
    for generation in &mut found {
        let is = |number: Option<u32>| number == Some(generation.number);
        (generation.next, generation.running, generation.booted) =
            (is(next), is(running), is(booted));
    }
    found
}

fn system_name(path: &Path) -> String {
    let Ok(text) = fs::read_to_string(path.join("nixos-version")) else {
        return String::new();
    };
    match captures(
        regex!(r"\A(\d+\.\d+)\.(\d{4})(\d\d)(\d\d)\..*\z"),
        text.trim(),
    ) {
        Some(found) => format!(
            "NixOS {}, packages from {}-{}-{}",
            group(&found, 1),
            group(&found, 2),
            group(&found, 3),
            group(&found, 4)
        ),
        None => format!("NixOS {}", text.trim()),
    }
}

fn kernel(path: &Path) -> String {
    let first = fs::read_dir(path.join("kernel-modules/lib/modules"))
        .ok()
        .and_then(|mut entries| entries.next()?.ok());
    first.map_or(String::new(), |entry| {
        entry
            .file_name()
            .to_string_lossy()
            .split('-')
            .next()
            .unwrap_or_default()
            .into()
    })
}

/// What Nix keeps: the number, if a system version is why, and the store path.
pub type Root = (Option<u32>, String);

pub fn roots(profile: &Path) -> io::Result<Vec<Root>> {
    let done = process::run(Command::new("nix-store").args(["--gc", "--print-roots"]))?;
    parse_roots(if done.success() { &done.out } else { "" }, profile)
}

fn parse_roots(text: &str, profile: &Path) -> io::Result<Vec<Root>> {
    let own = format!("{}-", profile.display());
    let root = |line: &str| {
        let (place, target) = line.rsplit_once(" -> ")?;
        target.strip_prefix("/nix/store/")?;
        // Quoted by newer versions of Nix.
        let number = place
            .trim_matches('"')
            .strip_prefix(&own)
            .and_then(|rest| rest.strip_suffix("-link")?.parse().ok());
        Some((
            number,
            target.split('/').take(4).collect::<Vec<_>>().join("/"),
        ))
    };
    let found: Vec<Root> = text.lines().filter_map(root).collect();
    if found.is_empty() {
        return Err(io::Error::other("Nix could not list what is in use")); // never call everything unused
    }
    Ok(found)
}

/// A set of versions. The first bit stands for everything that is no system
/// version.
type Bits = Box<[u64]>;

/// Who holds how much of the whole store.
#[derive(Debug, Default)]
pub struct Usage {
    /// The packages and bytes that just these versions hold.
    shares: HashMap<Bits, (u64, u64)>,
    /// The bit of each version.
    places: HashMap<u32, usize>,
    /// Bytes of a version with everything it needs.
    pub whole: HashMap<u32, u64>,
}

fn set(bits: &mut [u64], place: usize) {
    bits[place / 64] |= 1 << (place % 64);
}

fn has(bits: &[u64], place: usize) -> bool {
    bits[place / 64] & 1 << (place % 64) != 0
}

impl Usage {
    /// Packages and bytes that only these versions hold.
    pub fn freed(&self, numbers: &[u32]) -> (u64, u64) {
        let mut chosen = vec![0; self.places.len() / 64 + 1];
        for place in numbers.iter().filter_map(|number| self.places.get(number)) {
            set(&mut chosen, *place);
        }
        let only = |bits: &Bits| {
            bits.iter().any(|word| *word != 0)
                && bits
                    .iter()
                    .zip(&chosen)
                    .all(|(word, chosen)| word & !chosen == 0)
        };
        self.shares
            .iter()
            .filter(|(bits, _)| only(bits))
            .fold((0, 0), |sum, (_, share)| (sum.0 + share.0, sum.1 + share.1))
    }

    /// Packages and bytes nothing holds; a cleanup takes them along.
    pub fn unused(&self) -> (u64, u64) {
        self.shares
            .iter()
            .find(|(bits, _)| bits.iter().all(|word| *word == 0))
            .map_or((0, 0), |(_, share)| *share)
    }
}

pub fn open_database(database: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)
}

/// Who holds which package. `held`: what `roots` found.
fn compute_usage(held: &[Root], database: &Path) -> rusqlite::Result<Usage> {
    let store = open_database(database)?;
    let (mut sizes, mut ids, mut keys, mut derivers) =
        (Vec::new(), HashMap::new(), HashMap::new(), Vec::new());
    let mut asked = store.prepare("SELECT id, path, narSize, deriver FROM ValidPaths")?;
    let mut rows = asked.query([])?;
    while let Some(row) = rows.next()? {
        let place = sizes.len();
        keys.insert(row.get::<_, i64>(0)?, place);
        ids.insert(row.get::<_, String>(1)?, place);
        sizes.push(row.get::<_, Option<i64>>(2)?.unwrap_or(0).max(0) as u64);
        derivers.push(row.get::<_, Option<String>>(3)?);
    }
    let mut uses: Vec<Vec<usize>> = vec![Vec::new(); sizes.len()];
    let mut asked =
        store.prepare("SELECT referrer, reference FROM Refs WHERE referrer != reference")?;
    let mut rows = asked.query([])?;
    while let Some(row) = rows.next()? {
        if let (Some(user), Some(used)) = (
            keys.get(&row.get::<_, i64>(0)?),
            keys.get(&row.get::<_, i64>(1)?),
        ) {
            uses[*user].push(*used);
        }
    }
    // Nix also keeps the derivation a kept package was built from.
    for (place, deriver) in derivers.into_iter().enumerate() {
        uses[place].extend(deriver.and_then(|deriver| ids.get(&deriver)));
    }

    let mut numbers: Vec<u32> = held.iter().filter_map(|(number, _)| *number).collect();
    numbers.sort_unstable();
    numbers.dedup();
    let places: HashMap<u32, usize> = numbers
        .iter()
        .enumerate()
        .map(|(place, number)| (*number, place + 1))
        .collect();
    let words = places.len() / 64 + 1;
    let mut reach: Vec<u64> = vec![0; sizes.len() * words];
    for (number, path) in held {
        if let Some(place) = ids.get(path) {
            set(
                &mut reach[place * words..][..words],
                number.map_or(0, |number| places[&number]),
            );
        }
    }
    // Users before what they use: then every package is passed on just once.
    let mut waiting = vec![0usize; sizes.len()];
    for used in uses.iter().flatten() {
        waiting[*used] += 1;
    }
    let mut ready: Vec<usize> = (0..sizes.len())
        .filter(|place| waiting[*place] == 0)
        .collect();
    while let Some(place) = ready.pop() {
        for used in &uses[place] {
            for word in 0..words {
                reach[used * words + word] |= reach[place * words + word];
            }
            waiting[*used] -= 1;
            if waiting[*used] == 0 {
                ready.push(*used);
            }
        }
    }

    let mut shares: HashMap<Bits, (u64, u64)> = HashMap::new();
    for (bits, size) in reach.chunks(words).zip(&sizes) {
        let share = shares.entry(bits.into()).or_default();
        *share = (share.0 + 1, share.1 + size);
    }
    let size = |place| {
        shares
            .iter()
            .filter(|(bits, _)| has(bits, place))
            .map(|(_, (_, size))| size)
            .sum()
    };
    let whole = places
        .iter()
        .map(|(number, place)| (*number, size(*place)))
        .collect();
    Ok(Usage {
        shares,
        places,
        whole,
    })
}

/// What an answer depends on: when the database changed, and the roots.
type Known = (Vec<Option<std::time::SystemTime>>, Vec<Root>);

/// `usage` of the store as it is now; the last answer while nothing changed.
pub fn fetch_usage() -> Result<Arc<Usage>, String> {
    static MEASURED: Mutex<Option<(Known, Arc<Usage>)>> = Mutex::new(None);
    let mut held = roots(&paths::system_profile()).map_err(|error| error.to_string())?;
    held.sort();
    let changed = ["", "-wal"].map(|end| {
        fs::metadata(format!("{DATABASE}{end}"))
            .and_then(|about| about.modified())
            .ok()
    });
    let key = (changed.to_vec(), held);
    let mut last = lock(&MEASURED);
    if let Some((_, found)) = last.as_ref().filter(|(known, _)| *known == key) {
        return Ok(found.clone());
    }
    let found =
        Arc::new(compute_usage(&key.1, Path::new(DATABASE)).map_err(|error| error.to_string())?);
    *last = Some((key, found.clone()));
    Ok(found)
}

/// The store paths in use, and the database that lists everything.
pub fn fetch_live_paths() -> io::Result<(Vec<String>, PathBuf)> {
    let mut paths: Vec<String> = roots(&paths::system_profile())?
        .into_iter()
        .map(|(_, path)| path)
        .collect();
    paths.sort();
    paths.dedup();
    Ok((paths, DATABASE.into()))
}

#[cfg(test)]
pub mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::structures::format_ranges;

    pub struct Case {
        pub folder: tempfile::TempDir,
    }

    impl Case {
        /// Versions 1, 2, 3 and 10; the last one is installed.
        pub fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let root = folder.path();
            for number in [1, 2, 3, 10] {
                let system = root.join(format!("v{number}"));
                fs::create_dir_all(system.join("kernel-modules/lib/modules/7.3.8-cachyos"))
                    .unwrap();
                fs::write(system.join("nixos-version"), "27.05.20261201.c555305\n").unwrap();
                symlink(system, root.join(format!("system-{number}-link"))).unwrap();
            }
            symlink("system-10-link", root.join("system")).unwrap();
            Self { folder }
        }

        pub fn place(&self, running: &str, booted: &str) -> SystemPaths {
            let root = self.folder.path();
            SystemPaths {
                profile: root.join("system"),
                running: root.join(running),
                booted: root.join(booted),
            }
        }
    }

    /// A store of packages (name, size, the derivation it was built from).
    pub fn store(database: &Path, paths: &[(&str, i64, Option<&str>)], refs: &[(&str, &str)]) {
        let store = Connection::open(database).unwrap();
        store.execute_batch("CREATE TABLE ValidPaths (id INTEGER PRIMARY KEY, path TEXT UNIQUE, narSize INTEGER, deriver TEXT); CREATE TABLE Refs (referrer, reference)").unwrap();
        let id = |name: &str| {
            paths
                .iter()
                .position(|(other, _, _)| *other == name)
                .unwrap() as i64
                + 1
        };
        for (name, size, deriver) in paths {
            store
                .execute(
                    "INSERT INTO ValidPaths VALUES (?, ?, ?, ?)",
                    (id(name), name, size, deriver),
                )
                .unwrap();
        }
        for (user, used) in refs {
            store
                .execute("INSERT INTO Refs VALUES (?, ?)", (id(user), id(used)))
                .unwrap();
        }
    }

    #[test]
    fn generations_and_their_states() {
        let case = Case::new();
        let found = list(&case.place("v3", "v2"));
        assert_eq!(
            found.iter().map(|one| one.number).collect::<Vec<_>>(),
            [10, 3, 2, 1]
        );
        assert_eq!(
            found.iter().map(Generation::state).collect::<Vec<_>>(),
            ["After a restart", "Running now", "Until the restart", ""]
        );
        assert_eq!(
            found.iter().map(Generation::free).collect::<Vec<_>>(),
            [false, false, false, true]
        );
        assert_eq!(
            (found[0].system.as_str(), found[0].kernel.as_str()),
            ("NixOS 27.05, packages from 2026-12-01", "7.3.8")
        );
    }

    #[test]
    fn the_same_system_twice_is_in_use_once() {
        let case = Case::new();
        for number in [4, 11] {
            symlink(
                case.folder.path().join("v10"),
                case.folder.path().join(format!("system-{number}-link")),
            )
            .unwrap();
        }
        let used: Vec<u32> = list(&case.place("v10", "v10"))
            .iter()
            .filter(|one| !one.free())
            .map(|one| one.number)
            .collect();
        assert_eq!(used, [10]);
    }

    #[test]
    fn what_versions_free() {
        let folder = tempfile::tempdir().unwrap();
        let database = folder.path().join("db.sqlite");
        let paths = [
            ("s1", 1, None),
            ("s2", 2, None),
            ("s3", 4, None),
            ("old", 10, None),
            ("all", 100, Some("made")),
            ("made", 1000, None),
            ("dead", 5, None),
            ("app", 50, None),
        ];
        let refs = [
            ("s1", "old"),
            ("s2", "old"),
            ("s1", "all"),
            ("s2", "all"),
            ("s3", "all"),
            ("s2", "app"),
            ("app", "all"),
            ("all", "all"),
        ];
        store(&database, &paths, &refs);
        let held = [
            (Some(1), "s1"),
            (Some(2), "s2"),
            (Some(3), "s3"),
            (None, "app"),
            (None, "gone"),
        ]
        .map(|(number, path)| (number, path.to_owned()));
        let found = compute_usage(&held, &database).unwrap();
        assert_eq!(found.freed(&[1]), (1, 1));
        assert_eq!(found.freed(&[1, 2]), (3, 13)); // `old` only comes free with both
        assert_eq!(found.freed(&[1, 2, 3]), (4, 17)); // another root holds the rest
        assert_eq!((found.freed(&[]), found.unused()), ((0, 0), (1, 5)));
        assert_eq!(
            found.whole,
            HashMap::from([(1, 1111), (2, 1162), (3, 1104)])
        );
    }

    #[test]
    fn more_versions_than_one_word_holds() {
        let folder = tempfile::tempdir().unwrap();
        let database = folder.path().join("db.sqlite");
        let names: Vec<String> = (0..100).map(|number| format!("s{number}")).collect();
        let mut paths: Vec<(&str, i64, Option<&str>)> =
            names.iter().map(|name| (name.as_str(), 1, None)).collect();
        paths.push(("both", 10, None));
        store(&database, &paths, &[("s0", "both"), ("s99", "both")]);
        let held: Vec<Root> = names
            .iter()
            .enumerate()
            .map(|(number, name)| (Some(number as u32), name.clone()))
            .collect();
        let found = compute_usage(&held, &database).unwrap();
        assert_eq!(
            (found.freed(&[99]), found.freed(&[0, 99])),
            ((1, 1), (3, 12))
        );
    }

    #[test]
    fn lists_of_roots() {
        let profile = Path::new("/p/system");
        for quote in ["\"", ""] {
            let text = format!(
                "{quote}/p/system-7-link{quote} -> /nix/store/a\n{quote}{{censored}}{quote} -> /nix/store/b/bin/x\nnoise\n/home/x/result -> /tmp/x\n"
            );
            assert_eq!(
                parse_roots(&text, profile).unwrap(),
                [
                    (Some(7), "/nix/store/a".to_owned()),
                    (None, "/nix/store/b".to_owned())
                ]
            );
        }
        assert!(parse_roots("", profile).is_err());
    }

    #[test]
    fn texts() {
        assert_eq!(
            [
                format_ranges(&[5, 1, 2, 3, 8, 9]),
                format_ranges(&[4]),
                format_ranges(&[])
            ],
            ["1–3, 5 and 8, 9", "4", ""]
        );
    }
}
