//! Fetch store paths from the binary caches with our own downloader.
//!
//! Nix cannot pause a download, continue a half-finished file later, or take a
//! speed limit from an ordinary user. So the compressed archives are downloaded
//! into a folder laid out like a binary cache, and `nix copy` imports them. The
//! daemon still checks every signature against its trusted keys.

use std::collections::{HashMap, HashSet};
use std::fs::{self};
use std::io::{self};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::{Archive, store_hash, store_name};
use crate::nix::download::{Fetcher, size_of};
use crate::structures::{Progress, Transfer};
use crate::utils::{Control, Error, Meter, Result, lock, process};

const CONNECTIONS: usize = 6;

/// Files; with more, something else is wrong.
const MAX_BAD: usize = 20;

/// A folder holding the archives, complete or partial.
pub struct Mirror {
    folder: PathBuf,
}

/// One file to download, and the store paths it serves.
struct MirrorFile<'a> {
    file: PathBuf,
    archive: &'a Archive,
    paths: Vec<String>,
}

#[derive(Default)]
struct Transfers {
    done: HashMap<PathBuf, u64>,
    states: HashMap<PathBuf, (Transfer, u64)>,
    told: HashMap<PathBuf, Instant>,
    meter: Meter,
    last: Option<Instant>,
    failure: Option<String>,
    bad: HashSet<PathBuf>,
}

type Report<'a> = &'a (dyn Fn(Progress) + Sync);

type OnFile<'a> = &'a (dyn Fn(&[String], f64) + Sync);

impl Mirror {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    fn file(&self, archive: &Archive) -> PathBuf {
        self.folder.join(
            archive
                .download
                .url
                .splitn(4, '/')
                .nth(3)
                .unwrap_or_default(),
        )
    }

    /// Download everything. `on_file(store paths, fraction)` follows every
    /// single archive. Returns the store paths whose file is no good, for Nix
    /// to get itself.
    pub fn fetch(
        &self,
        archives: &[Archive],
        control: &Control,
        report: Report,
        on_file: OnFile,
    ) -> Result<Vec<String>> {
        // The same archive can serve several paths.
        let mut wanted: Vec<MirrorFile> = Vec::new();
        let mut places = HashMap::new();
        for archive in archives {
            let file = self.file(archive);
            let place = *places.entry(file.clone()).or_insert_with(|| {
                wanted.push(MirrorFile {
                    file,
                    archive,
                    paths: Vec::new(),
                });
                wanted.len() - 1
            });
            wanted[place].paths.push(archive.path.clone());
        }
        let total = wanted
            .iter()
            .map(|item| item.archive.download.size.unwrap_or(0))
            .sum();
        let going = Mutex::new(Transfers::default());
        process::parallel_map(&wanted, CONNECTIONS, |item| {
            let result = self.fetch_one(item, control, &going, total, report, on_file);
            let mut now = lock(&going);
            match result {
                Err(Error::Cancelled) => (),
                Err(Error::BadFile(error)) => {
                    now.bad.insert(item.file.clone());
                    now.finish(item, total, report, on_file);
                    if now.bad.len() > MAX_BAD {
                        now.failure.get_or_insert(error);
                        control.stop();
                    }
                }
                // One failure ends the rest; every partial file stays.
                Err(error) => {
                    now.failure.get_or_insert(error.to_string());
                    control.stop();
                }
                Ok(()) => now.finish(item, total, report, on_file),
            }
        });
        let going = going
            .into_inner()
            .unwrap_or_else(|broken| broken.into_inner());
        if let Some(failure) = going.failure {
            return Err(Error::new(failure));
        }
        control.check()?;
        Ok(archives
            .iter()
            .filter(|archive| going.bad.contains(&self.file(archive)))
            .map(|archive| archive.path.clone())
            .collect())
    }

    fn fetch_one(
        &self,
        item: &MirrorFile,
        control: &Control,
        going: &Mutex<Transfers>,
        total: u64,
        report: Report,
        on_file: OnFile,
    ) -> Result<()> {
        let (file, download) = (&item.file, &item.archive.download);
        let unwritable = |error: io::Error| Error::new(error.to_string());
        fs::create_dir_all(file.parent().unwrap_or(&self.folder)).map_err(unwritable)?;
        if file.exists()
            && size_of(file) >= download.size.unwrap_or(0)
            && item.archive.genuine(file)
        {
            return Ok(());
        }
        let mut follow =
            |progress: Progress| lock(going).follow(item, &progress, total, report, on_file);
        for last_try in [false, true] {
            Fetcher::new(control, item.archive.headers.clone(), &mut follow).fetch(
                &download.url,
                file,
                download.size,
            )?;
            if item.archive.genuine(file) {
                break;
            }
            fs::remove_file(file).map_err(unwritable)?;
            if last_try {
                return Err(Error::BadFile(format!(
                    "{} does not match its checksum",
                    store_name(&item.archive.path)
                )));
            }
        }
        Ok(())
    }

    /// The `nix copy` that imports the archives; paths go to its stdin.
    pub fn command(&self, archives: &[&Archive]) -> io::Result<Command> {
        fs::write(self.folder.join("nix-cache-info"), "StoreDir: /nix/store\n")?;
        for archive in archives {
            let file = self.file(archive);
            let url = format!(
                "URL: {}",
                file.strip_prefix(&self.folder).unwrap_or(&file).display()
            );
            let text: Vec<&str> = archive
                .narinfo
                .lines()
                .map(|line| {
                    if line.starts_with("URL: ") {
                        url.as_str()
                    } else {
                        line
                    }
                })
                .collect();
            fs::write(
                self.folder
                    .join(format!("{}.narinfo", store_hash(&archive.path))),
                text.join("\n") + "\n",
            )?;
        }
        let mut command = Command::new("nix");
        command.args([
            "copy",
            "--no-recursive",
            "--stdin",
            "--from",
            &format!("file://{}", self.folder.display()),
        ]);
        Ok(command)
    }

    /// Bytes of an earlier run, whole and partial.
    pub fn size(&self) -> u64 {
        fn below(folder: &Path) -> u64 {
            let entries = fs::read_dir(folder).into_iter().flatten().flatten();
            entries
                .map(|entry| {
                    if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                        below(&entry.path())
                    } else {
                        size_of(&entry.path())
                    }
                })
                .sum()
        }
        below(&self.folder)
    }

    pub fn clear(&self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

impl Transfers {
    fn follow(
        &mut self,
        item: &MirrorFile,
        progress: &Progress,
        total: u64,
        report: Report,
        on_file: OnFile,
    ) {
        let (file, now) = (&item.file, progress.done);
        let before = self.done.insert(file.clone(), now).unwrap_or(now);
        if progress.state == Transfer::Downloading && now > before {
            self.meter.add(now - before);
        }
        self.states
            .insert(file.clone(), (progress.state, progress.wait));
        // Not for every few kilobytes.
        if self
            .told
            .get(file)
            .is_none_or(|told| told.elapsed() > Duration::from_millis(200))
        {
            self.told.insert(file.clone(), Instant::now());
            on_file(
                &item.paths,
                item.archive
                    .download
                    .size
                    .filter(|size| *size > 0)
                    .map_or(0.0, |size| (now as f64 / size as f64).min(0.99)),
            );
        }
        self.tell(total, progress.state != Transfer::Downloading, report);
    }

    fn finish(&mut self, item: &MirrorFile, total: u64, report: Report, on_file: OnFile) {
        self.done
            .insert(item.file.clone(), item.archive.download.size.unwrap_or(0));
        self.states.remove(&item.file);
        on_file(&item.paths, 1.0);
        self.tell(total, false, report);
    }

    fn tell(&mut self, total: u64, force: bool, report: Report) {
        if !force
            && self
                .last
                .is_some_and(|last| last.elapsed() < Duration::from_millis(250))
        {
            return;
        }
        self.last = Some(Instant::now());
        let active = |wanted: &Transfer| self.states.values().any(|(state, _)| state == wanted);
        let state = [
            Transfer::Downloading,
            Transfer::Paused,
            Transfer::Reconnecting,
        ]
        .into_iter()
        .find(active)
        .unwrap_or(Transfer::Downloading);
        report(Progress {
            state,
            done: self.done.values().sum(),
            total: Some(total),
            speed: if state == Transfer::Downloading {
                self.meter.speed()
            } else {
                0.0
            },
            wait: self
                .states
                .values()
                .map(|(_, wait)| *wait)
                .max()
                .unwrap_or(0),
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sha2::{Digest, Sha256};

    use super::super::find_dependents;
    use super::*;
    use crate::nix::download::tests::{serve, sri};
    use crate::structures::Download;
    use crate::utils::to_hex;

    /// Files of a binary cache.
    struct Case {
        contents: Arc<Mutex<HashMap<String, Vec<u8>>>>,
        address: String,
        mirror: Mirror,
        _folder: tempfile::TempDir,
    }

    impl Case {
        fn new() -> Self {
            let (contents, folder) = (
                Arc::new(Mutex::new(HashMap::<String, Vec<u8>>::new())),
                tempfile::tempdir().unwrap(),
            );
            let files = contents.clone();
            let address = serve(move |path, _| {
                files
                    .lock()
                    .unwrap()
                    .get(path)
                    .map_or((404, vec![], 0), |data| (200, data.clone(), usize::MAX))
            });
            Self {
                contents,
                address,
                mirror: Mirror::new(folder.path().into()),
                _folder: folder,
            }
        }

        /// `listed` is the checksum of the packed file as the cache names it.
        fn archive(
            &self,
            name: &str,
            content: &[u8],
            packed: Option<&[u8]>,
            needs: &str,
            listed: Option<&[u8]>,
        ) -> Archive {
            let packed =
                packed.map_or_else(|| zstd::encode_all(content, 0).unwrap(), <[u8]>::to_vec);
            let narinfo = format!(
                "URL: nar/{name}\nCompression: zstd\nNarHash: sha256:{}\nNarSize: {}\nReferences: {needs}",
                to_hex(&Sha256::digest(content)),
                content.len()
            );
            let download = Download {
                url: format!("{}/nar/{name}", self.address),
                hash: sri(listed.unwrap_or(&packed)),
                size: Some(packed.len() as u64),
            };
            self.contents
                .lock()
                .unwrap()
                .insert(format!("/nar/{name}"), packed);
            Archive {
                path: format!("/nix/store/{}-{name}", name[..1].repeat(32)),
                narinfo,
                download,
                headers: vec![],
            }
        }

        fn fetch(&self, archives: &[Archive]) -> Result<Vec<String>> {
            let bad = self
                .mirror
                .fetch(archives, &Control::default(), &|_| (), &|_, _| ())?;
            Ok(bad.iter().map(|path| store_name(path).to_owned()).collect())
        }
    }

    #[test]
    fn outdated_checksum_of_the_packed_file() {
        let case = Case::new();
        assert_eq!(
            case.fetch(&[case.archive(
                "a",
                &b"content".repeat(999),
                None,
                "",
                Some(b"packed differently")
            )])
            .unwrap(),
            [""; 0]
        );
    }

    #[test]
    fn a_bad_file_does_not_stop_the_others() {
        let case = Case::new();
        let (good, gone) = (
            case.archive("a", b"fine", None, "", None),
            case.archive("d", b"gone", None, "", None),
        );
        case.contents.lock().unwrap().remove("/nar/d");
        let wrong = case.archive(
            "b",
            b"content",
            Some(&zstd::encode_all(&b"other!!"[..], 0).unwrap()),
            "",
            Some(b"x"),
        );
        let broken = case.archive("c", b"content", Some(b"no archive"), "", Some(b"x"));
        let (kept, thrown) = (case.mirror.file(&good), case.mirror.file(&wrong));
        assert_eq!(
            case.fetch(&[wrong, good, broken, gone]).unwrap(),
            ["b", "c", "d"]
        );
        assert!(kept.exists() && !thrown.exists());
    }

    #[test]
    fn many_bad_files_end_it() {
        let case = Case::new();
        let archives: Vec<_> = (0..MAX_BAD + 5)
            .map(|number| case.archive(&format!("a{number}"), b"x", None, "", None))
            .collect();
        case.contents.lock().unwrap().clear();
        assert!(case.fetch(&archives).is_err());
    }

    #[test]
    fn wrong_size_in_the_list() {
        let case = Case::new();
        for size in [3, 1_000_000] {
            let mut archive = case.archive("a", &b"content".repeat(99), None, "", None);
            archive.download.size = Some(size);
            assert_eq!(case.fetch(&[archive]).unwrap(), [""; 0]);
        }
    }

    #[test]
    fn what_needs_a_bad_file_comes_later() {
        let case = Case::new();
        let long = |name: &str| format!("{}-{name}", name.repeat(32));
        let archives = [("a", "a"), ("b", "a"), ("c", "b"), ("d", "")].map(|(name, need)| {
            case.archive(
                name,
                b"",
                None,
                &if need.is_empty() {
                    String::new()
                } else {
                    long(need)
                },
                None,
            )
        });
        assert_eq!(
            find_dependents(&archives, &[archives[0].path.clone()]),
            HashSet::from([archives[1].path.clone(), archives[2].path.clone()])
        );
        assert!(find_dependents(&archives, &[]).is_empty());
    }

    #[test]
    fn what_nix_gets_to_import() {
        let case = Case::new();
        let archive = case.archive("a", b"fine", None, "", None);
        case.fetch(std::slice::from_ref(&archive)).unwrap();
        let command = case.mirror.command(&[&archive]).unwrap();
        assert!(
            command
                .get_args()
                .any(|word| word.to_string_lossy().starts_with("file:///"))
        );
        let text = fs::read_to_string(
            case.mirror
                .folder
                .join(format!("{}.narinfo", "a".repeat(32))),
        )
        .unwrap();
        assert!(
            text.starts_with("URL: nar/a\nCompression: zstd\n"),
            "{text}"
        );
        assert!(case.mirror.size() > 0);
        case.mirror.clear();
        assert_eq!(case.mirror.size(), 0);
    }
}
