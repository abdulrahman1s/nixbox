//! Fetch store paths from the binary caches with our own downloader.
//!
//! Nix cannot pause a download, continue a half-finished file later, or take a
//! speed limit from an ordinary user. So the compressed archives are downloaded
//! into a folder laid out like a binary cache, and `nix copy` imports them. The
//! daemon still checks every signature against its trusted keys.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;

use crate::nix::download::{Fetcher, size_of};
use crate::structures::{Download, PackageDetails, Progress, Transfer};
use crate::utils::{
    Control, Error, Hasher, Headers, Meter, Result, captures, find_all, from_hex, group, has_hash,
    http, is_match, lock, parse_sri, process, regex,
};

const NIX32: &[u8] = b"0123456789abcdfghijklmnpqrsvwxyz";

const CONNECTIONS: usize = 6;

/// Files; with more, something else is wrong.
const MAX_BAD: usize = 20;

/// Questions to the caches at the same time.
const LOOKUPS: usize = 32;

/// What `nix build --dry-run` says.
#[derive(Debug, Default, PartialEq)]
pub struct DryRun {
    pub builds: usize,
    /// To fetch.
    pub paths: Vec<String>,
    /// Bytes, as Nix estimates them.
    pub download: u64,
    pub unpacked: u64,
    /// To build.
    pub derivations: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Archive {
    pub path: String,
    pub narinfo: String,
    pub download: Download,
    pub headers: Headers,
}

fn field<'a>(narinfo: &'a str, name: &str) -> &'a str {
    narinfo
        .lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(": "))
        .unwrap_or_default()
}

/// The part of a store path that tells it apart.
fn store_hash(path: &str) -> &str {
    path.strip_prefix("/nix/store/")
        .and_then(|name| name.get(..32))
        .unwrap_or_default()
}

/// The name of a store path without its hash.
pub fn store_name(path: &str) -> &str {
    path.get(44..).unwrap_or(path)
}

impl Archive {
    pub fn field(&self, name: &str) -> &str {
        field(&self.narinfo, name)
    }

    pub fn details(&self) -> PackageDetails {
        PackageDetails {
            host: http::host(&self.download.url).into(),
            unpacked: self.field("NarSize").parse().unwrap_or(0),
            needs: self
                .field("References")
                .split_whitespace()
                .map(|name| format!("/nix/store/{name}"))
                .collect(),
        }
    }

    /// Whether a file holds what the cache signed. That is the unpacked
    /// content: a cache may have packed it again and still name the old checksum
    /// of the packed file, which Nix does not look at either.
    fn genuine(&self, file: &Path) -> bool {
        has_hash(file, &self.download.hash).unwrap_or(false)
            || self.unpacks_right(file).unwrap_or(false)
    }

    fn unpacks_right(&self, file: &Path) -> io::Result<bool> {
        let packed = File::open(file)?;
        let mut unpacked: Box<dyn Read> = match self.field("Compression") {
            "zstd" => Box::new(zstd::Decoder::new(packed)?),
            "xz" => Box::new(liblzma::read::XzDecoder::new_multi_decoder(packed)),
            "bzip2" => Box::new(bzip2::read::MultiBzDecoder::new(packed)),
            "gzip" => Box::new(flate2::read::MultiGzDecoder::new(packed)),
            "none" => Box::new(packed),
            _ => return Ok(false),
        };
        let (Some(sri), Ok(size)) = (
            sri_from_nix(self.field("NarHash")),
            self.field("NarSize").parse::<u64>(),
        ) else {
            return Ok(false);
        };
        let Some((algorithm, wanted)) = parse_sri(&sri) else {
            return Ok(false);
        };
        let Some(mut hasher) = Hasher::new(algorithm) else {
            return Ok(false);
        };
        let (mut seen, mut buffer) = (0, vec![0; 1 << 20]);
        while seen <= size {
            match unpacked.read(&mut buffer)? {
                0 => break,
                read => {
                    seen += read as u64;
                    hasher.update(&buffer[..read]);
                }
            }
        }
        Ok(seen == size && hasher.finalize() == wanted)
    }
}

/// The store paths that need one of the `bad` ones, also indirectly.
pub fn find_dependents(archives: &[Archive], bad: &[String]) -> HashSet<String> {
    let mut late: HashSet<String> = bad.iter().cloned().collect();
    let needs: Vec<(&String, Vec<String>)> = archives
        .iter()
        .map(|archive| (&archive.path, archive.details().needs))
        .collect();
    loop {
        let found: Vec<String> = needs
            .iter()
            .filter(|(path, wanted)| {
                !late.contains(*path) && wanted.iter().any(|need| late.contains(need))
            })
            .map(|(path, _)| (*path).clone())
            .collect();
        if found.is_empty() {
            break;
        }
        late.extend(found);
    }
    late.retain(|path| !bad.contains(path));
    late
}

fn unit(name: &str) -> f64 {
    ["B", "KiB", "MiB", "GiB", "TiB"]
        .iter()
        .position(|unit| *unit == name)
        .map_or(1.0, |power| 1024f64.powi(power as i32))
}

pub fn parse_dry_run(text: &str) -> DryRun {
    let builds = captures(
        regex!(r"th(?:is|ese)(?: (\d+))? derivations? will be built"),
        text,
    )
    .map_or(0, |found| group(&found, 1).parse().unwrap_or(1));
    let derivations = find_all(regex!(r"(?m)^  (/nix/store/\S+\.drv)$"), text)
        .map(|found| group(&found, 1).to_owned())
        .collect();
    let fetch = regex!(
        r"th(?:is|ese)(?: \d+)? paths? will be fetched \(([\d.]+) (\w+) download, ([\d.]+) (\w+) unpacked\)"
    );
    let Some(fetch) = captures(fetch, text) else {
        return DryRun {
            builds,
            derivations,
            ..DryRun::default()
        };
    };
    let size = |number, name| {
        (group(&fetch, number).parse::<f64>().unwrap_or(0.0) * unit(group(&fetch, name))) as u64
    };
    let rest = &text[fetch.get(0).map_or(0, |all| all.end())..];
    let paths = find_all(regex!(r"(?m)^  (/nix/store/\S+)$"), rest)
        .map(|found| group(&found, 1).to_owned())
        .filter(|path| !path.ends_with(".drv"))
        .collect();
    DryRun {
        builds,
        paths,
        download: size(1, 2),
        unpacked: size(3, 4),
        derivations,
    }
}

/// `sha256:<base 32 or 16>` as an SRI hash.
pub fn sri_from_nix(value: &str) -> Option<String> {
    let digest = value.strip_prefix("sha256:")?;
    let raw = if digest.len() == 64 {
        from_hex(digest)
    } else {
        // The digits are 5 bits each, the last one the lowest.
        let mut raw = vec![0u8; 32];
        for (place, character) in digest.bytes().rev().enumerate() {
            let (value, bit) = (
                NIX32.iter().position(|digit| *digit == character)? as u16,
                place * 5,
            );
            let shifted = value << (bit % 8);
            *raw.get_mut(bit / 8)? |= shifted as u8;
            if let Some(next) = raw.get_mut(bit / 8 + 1) {
                *next |= (shifted >> 8) as u8;
            }
        }
        raw
    };
    (raw.len() == 32).then(|| format!("sha256-{}", BASE64_STANDARD.encode(raw)))
}

fn nix_setting(name: &str) -> String {
    process::run(Command::new("nix").args(["config", "show", name]))
        .map_or(String::new(), |done| done.out.trim().to_owned())
}

/// {host: (login, password)} of a netrc file.
fn parse_netrc(text: &str) -> HashMap<String, (String, String)> {
    let (mut found, mut host) = (HashMap::new(), None);
    let mut words = text
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(str::split_whitespace);
    while let Some(word) = words.next() {
        match word {
            "machine" => host = words.next().map(str::to_owned),
            "default" => host = None,
            "login" | "password" => {
                let value = words.next().unwrap_or_default().to_owned();
                if let Some(host) = &host {
                    let entry: &mut (String, String) = found.entry(host.clone()).or_default();
                    *(if word == "login" {
                        &mut entry.0
                    } else {
                        &mut entry.1
                    }) = value;
                }
            }
            _ => (),
        }
    }
    found
}

/// The addresses in Nix's order, with what each needs as a login.
pub fn fetch_caches() -> Vec<(String, Headers)> {
    let logins = parse_netrc(&fs::read_to_string(nix_setting("netrc-file")).unwrap_or_default());
    let addresses = nix_setting("substituters");
    let addresses = addresses.split_whitespace().map(|address| {
        address
            .split('?')
            .next()
            .unwrap_or_default()
            .trim_end_matches('/')
    });
    let headers = |address: &str| {
        let login = logins.get(http::host(address));
        login
            .map(|(name, password)| {
                (
                    "Authorization".into(),
                    format!(
                        "Basic {}",
                        BASE64_STANDARD.encode(format!("{name}:{password}"))
                    ),
                )
            })
            .into_iter()
            .collect()
    };
    addresses
        .filter(|address| address.starts_with("https://"))
        .map(|address| (address.to_owned(), headers(address)))
        .collect()
}

/// The Archive for a store path, or None when no cache answers for it.
fn find_archive(
    path: &str,
    caches: &[(String, Headers)],
    read: &dyn Fn(&str, &Headers) -> Result<Vec<u8>>,
) -> Option<Archive> {
    caches.iter().find_map(|(address, headers)| {
        let url = format!("{address}/{}.narinfo", store_hash(path));
        let narinfo = String::from_utf8(http::retry(|| read(&url, headers)).ok()?).ok()?;
        let file = field(&narinfo, "URL");
        if field(&narinfo, "StorePath") != path
            || !is_match(regex!(r"\A[\w./+=-]+\z"), file)
            || file.contains("..")
        {
            return None;
        }
        let download = Download {
            url: format!("{address}/{file}"),
            hash: sri_from_nix(field(&narinfo, "FileHash"))?,
            size: Some(field(&narinfo, "FileSize").parse().ok()?),
        };
        Some(Archive {
            path: path.into(),
            download,
            headers: headers.clone(),
            narinfo,
        })
    })
}

/// The Archives of the paths a cache has.
pub fn find_archives(
    paths: &[String],
    control: &Control,
    report: &(dyn Fn(usize, usize) + Sync),
) -> Result<Vec<Archive>> {
    let (caches, done) = (fetch_caches(), AtomicUsize::new(0));
    let found = process::parallel_map(paths, LOOKUPS, |path| {
        if control.stopped() {
            return None;
        }
        let found = find_archive(path, &caches, &|url, headers| {
            http::read(url, headers, None)
        });
        let done = done.fetch_add(1, Ordering::SeqCst) + 1;
        if done.is_multiple_of(25) || done == paths.len() {
            report(done, paths.len());
        }
        found
    });
    control.check()?;
    Ok(found.into_iter().flatten().collect())
}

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

    use super::*;
    use crate::nix::download::tests::{serve, sri};
    use crate::utils::to_hex;

    #[test]
    fn dry_run() {
        let path = |letter: &str| format!("/nix/store/{}-", letter.repeat(32));
        let text = format!(
            "evaluation warning: x\nthese 2 derivations will be built:\n  {}a.drv\n  {}b.drv\nthese 2 paths will be fetched (1.5 MiB download, 2.0 GiB unpacked):\n  {}tmux-3.8\n  {}tmux-3.8-man\n",
            path("a"),
            path("b"),
            path("c"),
            path("d")
        );
        let found = parse_dry_run(&text);
        assert_eq!(
            (
                found.builds,
                found.paths.len(),
                found.derivations.len(),
                found.download,
                found.unpacked
            ),
            (2, 2, 2, 1_572_864, 2 << 30)
        );
        assert_eq!(
            parse_dry_run("this derivation will be built:\n  /nix/store/x.drv").builds,
            1
        );
        assert_eq!(parse_dry_run(""), DryRun::default());
    }

    #[test]
    fn hash() {
        assert_eq!(
            sri_from_nix("sha256:0vga7g1rnp0pqpfalwgq8qba10nq3zbbavwmy94gm5crimb6gy2c").unwrap(),
            "sha256-TPhnVo2ZlfpI8pVvtdYf2IKgFkb4carcxRdcm8M76m0="
        );
        assert_eq!(
            sri_from_nix(&format!("sha256:{}", to_hex(&Sha256::digest("x")))).unwrap(),
            sri(b"x")
        );
        assert_eq!(
            (sri_from_nix("md5:x"), sri_from_nix("sha256:e")),
            (None, None)
        );
    }

    #[test]
    fn logins_of_a_netrc_file() {
        let found = parse_netrc(
            "# x\nmachine a.b\n  login me\n  password secret\ndefault login other password none\nmachine c.d login x password y",
        );
        assert_eq!(
            (found.len(), &found["a.b"], &found["c.d"]),
            (
                2,
                &("me".into(), "secret".into()),
                &("x".into(), "y".into())
            )
        );
    }

    #[test]
    fn a_path_no_cache_has() {
        let (path, caches) = (
            format!("/nix/store/{}-x", "a".repeat(32)),
            [
                ("https://a.b".to_owned(), vec![]),
                ("https://c.d".to_owned(), vec![]),
            ],
        );
        assert!(
            find_archive(&path, &caches, &|_, _| Err(Error::BadFile(
                "missing".into()
            )))
            .is_none()
        );
        let info = format!(
            "StorePath: {path}\nURL: nar/x.nar.xz\nFileHash: sha256:{}\nFileSize: 7\n",
            "0".repeat(64)
        );
        let answer = |url: &str, _: &Headers| {
            if url.starts_with("https://c.d/aaaa") {
                Ok(info.clone().into_bytes())
            } else {
                Err(Error::Status {
                    code: 404,
                    message: String::new(),
                })
            }
        };
        assert_eq!(
            find_archive(&path, &caches, &answer).unwrap().download.url,
            "https://c.d/nar/x.nar.xz"
        );
        for wrong in [
            info.replace("nar/x", "../x"),
            info.replace("-x\n", "-y\n"),
            info.replace("FileSize: 7", ""),
        ] {
            assert!(find_archive(&path, &caches, &|_, _| Ok(wrong.clone().into_bytes())).is_none());
        }
    }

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
