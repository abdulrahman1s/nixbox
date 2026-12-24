//! Check, download, build and install new releases of pinned apps.
//!
//! Every update is prepared in a copy of the checkout. The checkout itself
//! changes only once the new system is installed, so an update can be cancelled
//! at any point before that, and a rebuild keeps building the current versions
//! meanwhile.
//!
//! An app update changes only the app's entry in the versions file; nixpkgs and
//! flake.lock stay as they are. A system update (system.rs) moves those.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::download::{Control, Progress, Transfer, Trouble, fetch_to_store, partial_size};
use crate::nixcache::Details;
use crate::process::{self, git, lines, side_by_side};
use crate::settings::SETTINGS;
use crate::sources::{self, App, Release, SourceError, is_newer};
use crate::text::{captures, end, every, group, is, regex};
use crate::{ai, cache, history, hold, hold_while, json as js};

const PARALLEL: usize = 3; // downloads at the same time
/// Only these copies may become root. A launcher's PATH can lead to the plain
/// pkexec in the system profile, which fails without asking anything.
pub const PKEXEC: &str = "/run/wrappers/bin/pkexec";
pub const SUDO: &str = "/run/wrappers/bin/sudo";
/// pkexec starts programs with a PATH that is empty on NixOS; nixos-rebuild
/// looks up systemd-run and others there.
pub const ROOT_ENV: [&str; 2] = ["/run/current-system/sw/bin/env", "PATH=/run/wrappers/bin:/run/current-system/sw/bin"];
/// pkexec: the prompt was closed.
pub const DISMISSED: i32 = 126;
/// pkexec: not allowed, or no prompt.
pub const REFUSED: i32 = 127;
const PROFILE: &str = "/nix/var/nix/profiles/system";
const INSTALLED: &str = "etc/nixbox/installed.json";
const GIB: u64 = 1 << 30;
/// Free space to begin with and to stop a build at, as `df` counts it and as
/// Btrfs guarantees it.
const START_FREE: (u64, u64) = (35 * GIB, 20 * GIB);
const STOP_FREE: (u64, u64) = (20 * GIB, 8 * GIB);
const BOOT_FREE: u64 = GIB / 4;

pub static CONFIGURATION: LazyLock<String> = LazyLock::new(|| format!("nixosConfigurations.\"{}\"", SETTINGS.configuration));
pub static SYSTEM_ATTR: LazyLock<String> = LazyLock::new(|| format!("{}.config.system.build.toplevel", *CONFIGURATION));

// ── Results ──────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub struct UpdateError {
    pub message: String,
    /// Such as the end of a build log.
    pub details: String,
    /// Installed all the same, but services failed to restart.
    pub unclean: bool,
}

/// Why something did not run to its end.
#[derive(Debug, Clone, PartialEq)]
pub enum Stop {
    /// The user said so.
    Cancelled,
    Failed(UpdateError),
}

pub type Outcome<T> = Result<T, Stop>;

pub fn failed(message: impl Into<String>) -> Stop {
    failed_with(message, "")
}

pub fn failed_with(message: impl Into<String>, details: impl Into<String>) -> Stop {
    Stop::Failed(UpdateError { message: message.into(), details: details.into(), unclean: false })
}

/// Installed all the same, but services failed to restart.
pub fn unclean(done: &str, log: &[String]) -> Stop {
    let text = log.join("\n");
    let units = every(regex!("the following units failed: (.*)"), &text).last();
    let names: Vec<&str> = units.iter().flat_map(|found| group(found, 1).split(',')).map(|name| name.trim().trim_end_matches(".service")).collect();
    let services = if names.is_empty() { "Some services did not start again cleanly".into() } else { format!("These services did not start again: {}", names.join(", ")) };
    let message = format!("{done}. {services}. Restarting the computer usually fixes that.");
    Stop::Failed(UpdateError { message, details: tail(log), unclean: true })
}

/// What is shown of a log.
fn tail(log: &[String]) -> String {
    log[log.len().saturating_sub(60)..].join("\n")
}

impl std::fmt::Display for Stop {
    fn fmt(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str(match self {
            Stop::Cancelled => "Cancelled",
            Stop::Failed(error) => &error.message,
        })
    }
}

impl From<Trouble> for Stop {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::Stopped => Stop::Cancelled,
            Trouble::BadFile(reason) | Trouble::Failed(reason) => failed(reason),
        }
    }
}

impl From<SourceError> for Stop {
    fn from(error: SourceError) -> Self {
        failed(error.message)
    }
}

/// For files of the program's own work, where nothing sensible can be said.
impl From<io::Error> for Stop {
    fn from(error: io::Error) -> Self {
        failed(format!("A file could not be read or written: {error}"))
    }
}

pub fn read(file: &Path) -> Outcome<String> {
    fs::read_to_string(file).map_err(|error| failed(format!("{} cannot be read: {error}", file.display())))
}

pub fn read_json(file: &Path) -> Outcome<Value> {
    serde_json::from_str(&read(file)?).map_err(|error| failed(format!("{} cannot be read: {error}", file.display())))
}

/// An app as it was at the last check.
#[derive(Debug, Clone)]
pub struct Status {
    pub app: Arc<App>,
    pub installed: String,
    pub latest: Option<String>,
    pub size: Option<u64>,
    pub error: Option<String>,
}

impl Status {
    pub fn new(app: Arc<App>, installed: &str) -> Self {
        Status { app, installed: installed.into(), latest: None, size: None, error: None }
    }

    pub fn outdated(&self) -> bool {
        self.latest.as_ref().is_some_and(|latest| is_newer(latest, &self.installed))
    }
}

/// What installing the finished build changes, for the user to confirm.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// App, old version, new version.
    pub updates: Vec<(Arc<App>, String, String)>,
    /// Apps left out because they did not build.
    pub failed: Vec<Arc<App>>,
    /// Package changes that are not these updates.
    pub other_changes: Vec<String>,
    /// The checkout already differed from the system.
    pub pending_edits: bool,
    pub next_boot: bool,
    pub diff: String,
    /// Why other apps were left out.
    pub skipped: Vec<String>,
}

/// One store path that a system update downloads or builds.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub build: bool,
    pub details: Details,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Thinking,
    Answer,
    Problem,
}

/// What a running update reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Log(String),
    // About one app of several.
    Waiting(Arc<App>),
    Checking(Arc<App>),
    /// Without an app for a system update.
    Downloading(Option<Arc<App>>, Progress),
    Downloaded(Arc<App>),
    Failed(Arc<App>, String),
    Cancelled(Arc<App>),
    // About the whole.
    Preparing,
    /// A step of working out a system update, how far it is, and words about it.
    Step(crate::planning::Step, f64, String),
    Board(Vec<Piece>),
    Pieces(Vec<String>, f64),
    Importing,
    /// How many of how many packages, when that is known.
    Building(Option<(u64, u64)>),
    Paused,
    Installing,
    // About a change to the configuration.
    Finding,
    Found(String),
    Inspecting,
    /// The attempt, and how many there can be.
    Thinking(Option<(usize, usize)>),
    Trying(Option<(usize, usize)>),
    Proving,
    Asking,
    Ai(Part, String),
}

pub type Emit = Arc<dyn Fn(Event) + Send + Sync>;

// ── Free space ───────────────────────────────────────────────

/// The space Btrfs guarantees, or None on another file system.
fn btrfs_free() -> Option<u64> {
    let done = process::run(Command::new("btrfs").args(["filesystem", "usage", "-b", "/nix"])).ok()?;
    group(&captures(regex!(r"Free \(estimated\):.*\(min: (\d+)\)"), &done.out)?, 1).parse().ok()
}

/// Free bytes of the file system that holds a path.
pub fn free_space(path: &Path) -> Option<u64> {
    let about = rustix::fs::statvfs(path).ok()?;
    Some(about.f_bavail * about.f_frsize)
}

// ── State ────────────────────────────────────────────────────

pub fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| "/".into())
}

pub fn repo_path() -> PathBuf {
    let path = std::env::var("NIXBOX_REPO").ok().filter(|path| !path.is_empty()).unwrap_or_else(|| SETTINGS.flake.clone());
    match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => home().join(rest.trim_start_matches('/')),
        _ => path.into(),
    }
}

/// Partial downloads, settings and history.
pub fn state_path() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME").filter(|path| !path.is_empty()).map_or_else(|| home().join(".local/state"), PathBuf::from);
    base.join("nixbox")
}

fn runtime_path() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").filter(|path| !path.is_empty()).map_or_else(|| "/tmp".into(), PathBuf::from)
}

pub fn load_settings(state: &Path) -> Map<String, Value> {
    fs::read(state.join("settings.json")).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default()
}

fn save_setting(state: &Path, changes: &[(&str, Value)]) {
    let mut saved = load_settings(state);
    saved.extend(changes.iter().map(|(name, value)| ((*name).to_owned(), value.clone())));
    // Choices for the next time; the program works without them.
    let _ = fs::create_dir_all(state).and_then(|()| cache::replace(&state.join("settings.json"), &(js::ascii(&saved) + "\n")));
}

pub fn processors() -> u64 {
    std::thread::available_parallelism().map_or(1, |count| count.get() as u64)
}

/// Saved download bytes per second and build cores; 0 means no limit.
pub fn load_limits(state: &Path) -> (u64, u64) {
    let saved = load_settings(state);
    let number = |name: &str| saved.get(name).and_then(Value::as_f64).unwrap_or(0.0).max(0.0) as u64;
    (number("limit"), number("cores").min(processors()))
}

pub fn save_limits(state: &Path, limit: u64, cores: u64) {
    save_setting(state, &[("limit", json!(limit)), ("cores", json!(cores))]);
}

/// Which assistant, model and effort to use: the saved ones, or those asked for.
pub fn load_choice(state: &Path, asked: &ai::Asked) -> Option<ai::Choice> {
    ai::choice(load_settings(state).get("ai").unwrap_or(&Value::Null), asked, &ai::available())
}

pub fn save_choice(state: &Path, chosen: &ai::Choice) {
    let saved = load_settings(state).get("ai").cloned().unwrap_or_default();
    save_setting(state, &[("ai", ai::remember(saved, chosen))]);
}

// ── Versions ─────────────────────────────────────────────────

pub type Pins = Map<String, Value>;
/// What to pin apps to, None to take one out.
pub type NewPins = Vec<(Arc<App>, Option<Value>)>;

fn pins_in(file: &Path) -> Outcome<Pins> {
    if !file.exists() {
        return Ok(Pins::new()); // nothing is pinned yet
    }
    match read_json(file)? {
        Value::Object(pins) => Ok(pins),
        _ => Err(failed(format!("{} holds no versions", file.display()))),
    }
}

pub fn read_pins(repo: &Path) -> Outcome<Pins> {
    read_pins_of(repo, &sources::pin_files())
}

fn read_pins_of(repo: &Path, files: &[&str]) -> Outcome<Pins> {
    let mut pins = Pins::new();
    for file in files {
        pins.extend(pins_in(&repo.join(file))?);
    }
    Ok(pins)
}

pub fn pinned_version(pin: &Value) -> &str {
    js::text(pin, "version")
}

/// Set pins in the versions files, leaving every other entry alone.
pub fn write_pins(repo: &Path, changes: &NewPins) -> Outcome<()> {
    let mut files: Vec<&str> = changes.iter().map(|(app, _)| app.file).collect();
    files.sort_unstable();
    files.dedup();
    for file in files {
        let mut content = pins_in(&repo.join(file))?;
        for (app, pin) in changes.iter().filter(|(app, _)| app.file == file) {
            match pin {
                Some(pin) => drop(content.insert(app.id.clone(), pin.clone())),
                None => drop(content.shift_remove(&app.id)),
            }
        }
        put(repo, file, Some(&js::file(&content)))?;
    }
    Ok(())
}

/// Write or delete a file of a checkout, and tell Git when it is new or gone:
/// a flake sees only files that Git knows.
pub fn put(root: &Path, file: &str, text: Option<&str>) -> Outcome<()> {
    let path = root.join(file);
    let tell_git = |words: &[&str]| match git(root, &[words, &["--", file]].concat()) {
        Ok(done) if done.worked() => Ok(()),
        Ok(done) => Err(failed_with(format!("Git did not accept {file}"), done.err)),
        Err(error) => Err(failed(format!("cannot start git: {error}"))),
    };
    let unwritable = |error: io::Error| failed(format!("{} cannot be written: {error}", path.display()));
    let folder = path.parent().unwrap_or(root);
    let Some(text) = text else {
        if path.symlink_metadata().is_ok() {
            fs::remove_file(&path).map_err(unwritable)?;
        }
        tell_git(&["rm", "--cached", "--quiet", "--force", "--ignore-unmatch"])?;
        // Folders that are empty now; this fails for the others.
        for parent in folder.ancestors().take_while(|parent| *parent != root) {
            if fs::remove_dir(parent).is_err() {
                break;
            }
        }
        return Ok(());
    };
    let known = path.metadata().map(|about| about.permissions());
    let mode = known.as_ref().map_or_else(|_| fs::Permissions::from_mode(0o644), Clone::clone);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    fs::create_dir_all(folder).map_err(unwritable)?;
    let mut new = tempfile::Builder::new().prefix(&format!(".{name}.")).tempfile_in(folder).map_err(unwritable)?;
    new.write_all(text.as_bytes()).and_then(|()| new.as_file().set_permissions(mode)).map_err(unwritable)?;
    new.persist(&path).map_err(|error| unwritable(error.error))?;
    if known.is_err() { tell_git(&["add"]) } else { Ok(()) }
}

/// Versions in the installed system; the pins for one built before it recorded
/// them.
pub fn installed_versions(repo: &Path, profile: &Path) -> Outcome<HashMap<String, String>> {
    let mut versions: HashMap<String, String> = read_pins(repo)?.iter().map(|(id, pin)| (id.clone(), pinned_version(pin).to_owned())).collect();
    let recorded = fs::read(profile.join(INSTALLED)).ok().and_then(|text| serde_json::from_slice::<HashMap<String, String>>(&text).ok());
    versions.extend(recorded.unwrap_or_default());
    Ok(versions)
}

/// Whether one of these store names is the app; a pin can outlive it.
fn is_present(app: &App, names: &[&str]) -> bool {
    let version = |name: &&str| {
        name.strip_prefix(app.pname())
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|rest| rest.strip_prefix('v').unwrap_or(rest).starts_with(|first: char| first.is_ascii_digit()))
    };
    app.indirect || app.unpinned() || names.iter().any(version)
}

pub fn system_profile() -> PathBuf {
    PROFILE.into()
}

/// What a link leads to in the end; a path that does not exist stays as it is.
pub fn resolved(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| fs::read_link(path).unwrap_or_else(|_| path.into()))
}

/// The state of every installed app, updates first.
pub fn check(repo: &Path, sizes: bool) -> Outcome<Vec<Status>> {
    sources::register(repo);
    let installed = installed_versions(repo, Path::new(PROFILE))?;
    let closure = process::run(Command::new("nix-store").args(["--query", "--requisites", PROFILE])).map_or(String::new(), |done| done.out);
    let names: Vec<&str> = closure.split_whitespace().filter_map(|path| path.rsplit('/').next()?.get(33..)).collect();
    let mut apps = sources::apps();
    apps.retain(|app| !app.hidden && installed.contains_key(&app.id) && (names.is_empty() || is_present(app, &names)));
    let found = side_by_side(&apps, 8, |app| {
        let mut status = Status::new(app.clone(), &installed[&app.id]);
        if !app.unpinned() {
            match app.latest() {
                Ok(latest) => status.latest = Some(latest),
                Err(error) => status.error = Some(error.message),
            }
            if let Some(latest) = status.latest.as_ref().filter(|_| sizes && status.outdated()) {
                status.size = app.url(latest).ok().and_then(|url| sources::remote_size(&url));
            }
        }
        status
    });
    Ok(in_order(found))
}

type Known = Map<String, Value>;

/// Keep what a check found for the next start (cache.rs).
pub fn remember(state: &Path, found: &[Status]) {
    let mut known: Known = cache::load(state, "apps", &Value::Null).map_or_else(Known::new, |(known, _)| known);
    known.extend(found.iter().filter_map(|status| Some((status.app.id.clone(), json!([status.latest.as_ref()?, status.size])))));
    let kept: Known = found.iter().filter_map(|status| Some((status.app.id.clone(), known.get(&status.app.id)?.clone()))).collect();
    cache::save(state, "apps", &kept, &Value::Null);
}

/// What the last check found, with the versions that are installed now, and
/// when it was.
pub fn remembered(state: &Path, repo: &Path) -> Option<(Vec<Status>, f64)> {
    sources::register(repo);
    remembered_with(state, &installed_versions(repo, Path::new(PROFILE)).ok()?)
}

fn remembered_with(state: &Path, installed: &HashMap<String, String>) -> Option<(Vec<Status>, f64)> {
    let (known, when) = cache::load::<HashMap<String, (String, Option<u64>)>>(state, "apps", &Value::Null)?;
    let status = |app: Arc<App>| {
        let mut status = Status::new(app.clone(), installed.get(&app.id)?);
        match known.get(&app.id) {
            Some((latest, size)) => (status.latest, status.size) = (Some(latest.clone()), *size),
            None if !app.unpinned() => return None,
            None => (),
        }
        Some(status)
    };
    let found: Vec<Status> = sources::apps().into_iter().filter(|app| !app.hidden).filter_map(status).collect();
    (!found.is_empty() && !known.is_empty()).then(|| (in_order(found), when))
}

/// Updates first.
fn in_order(mut found: Vec<Status>) -> Vec<Status> {
    found.sort_by_cached_key(|status| (!status.outdated(), status.app.name.to_lowercase()));
    found
}

/// The statuses of each category, without the empty ones.
pub fn by_category(found: &[Status]) -> Vec<(&'static str, Vec<Status>)> {
    let group = |name| (name, found.iter().filter(|status| status.app.category == name).cloned().collect::<Vec<_>>());
    sources::CATEGORIES.into_iter().map(group).filter(|(_, group)| !group.is_empty()).collect()
}

// ── Reading logs ─────────────────────────────────────────────

/// The apps whose own derivation failed, by name.
fn blame(apps: &[Arc<App>], log: &str) -> Vec<Arc<App>> {
    let told: String = log.lines().filter(|line| is(regex!("error:|Cannot build|build of|builder for"), line)).map(|line| format!("{line}\n")).collect();
    let names: Vec<&str> = every(regex!(r"/nix/store/[a-z0-9]{32}-([^'\s]+)\.drv"), &told).map(|found| group(&found, 1)).collect();
    let own = |app: &App, name: &str| name.strip_prefix(app.pname()).is_some_and(|rest| is(regex!(r"\A(-\d|-sandboxed|\z)"), rest));
    apps.iter().filter(|app| names.iter().any(|name| own(app, name))).cloned().collect()
}

/// The changes `nvd diff` lists, except those of these apps.
pub fn other_changes(diff: &str, apps: &[Arc<App>]) -> Vec<String> {
    let change = |line: &str| {
        let found = captures(regex!(r"\A\[([UDCAR])[^\]]*\]\s+#\d+\s+(\S+)\s+(.*)"), line)?;
        let (name, versions) = (group(&found, 2), group(&found, 3));
        // Also a different number of generated files.
        if name.starts_with("unit-") || is(regex!(r"\A<none>( x\d+)? -> <none>( x\d+)?\z"), versions.trim()) {
            return None;
        }
        if apps.iter().any(|app| name.strip_prefix(app.pname()).is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))) {
            return None;
        }
        Some(match group(&found, 1) {
            "A" => format!("{name}: added"),
            "R" => format!("{name}: removed"),
            _ => format!("{name}: {versions}"),
        })
    };
    diff.lines().filter_map(change).collect()
}

// ── A running update ─────────────────────────────────────────

/// A program that can be stopped from another thread while one waits for it.
pub struct Process(OwnedFd);

impl Process {
    fn of(child: &Child) -> io::Result<Process> {
        let id = i32::try_from(child.id()).ok().and_then(rustix::process::Pid::from_raw).ok_or(io::ErrorKind::NotFound)?;
        Ok(Process(rustix::process::pidfd_open(id, rustix::process::PidfdFlags::empty())?))
    }

    pub fn running(&self) -> bool {
        // Readable once the process has ended.
        let mut asked = [rustix::event::PollFd::new(&self.0, rustix::event::PollFlags::IN)];
        rustix::event::poll(&mut asked, Some(&rustix::event::Timespec::default())).is_ok_and(|ended| ended == 0)
    }

    fn signal(&self, signal: rustix::process::Signal) {
        // One that has ended already needs none.
        let _ = rustix::process::pidfd_send_signal(&self.0, signal);
    }

    pub fn terminate(&self) {
        self.signal(rustix::process::Signal::TERM);
    }

    pub fn kill(&self) {
        self.signal(rustix::process::Signal::KILL);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Active,
    Ready,
    Failed,
    Cancelled,
}

/// One app of a running update.
#[derive(Clone)]
pub struct Job {
    pub control: Control,
    pub state: JobState,
    release: Option<Release>,
    error: String,
}

/// What a changed core limit does to a running build.
#[derive(Debug, Clone, PartialEq)]
pub enum Applied {
    /// It starts again.
    Restarted,
    /// It starts again after this package, which was built for so long.
    After(String, Duration),
}

#[derive(Default)]
pub struct Now {
    /// The one that builds, or whatever else runs.
    pub process: Option<Arc<Process>>,
    /// Two can run at the same time.
    started: Vec<Arc<Process>>,
    pub installing: bool,
    pub log: Vec<String>,
    /// In the order in which they joined.
    jobs: Vec<(Arc<App>, Job)>,
    /// Can apps join; can they still leave.
    open: bool,
    pub building: bool,
    /// A build that was stopped to start again.
    pub interrupted: bool,
    /// What the last build was started with.
    pub build_cores: u64,
    /// Of a system update: derivations and when their build started.
    pub at_work: Vec<(String, Instant)>,
    /// A new core limit waits for a long build.
    pub cores_wait: bool,
}

impl Now {
    fn builds(&self) -> bool {
        self.building && self.process.as_ref().is_some_and(|process| process.running())
    }

    /// Stop the build so that it starts again.
    fn interrupt(&mut self) {
        self.interrupted = true;
        if let Some(process) = &self.process {
            process.terminate();
        }
    }

    fn job(&self, app: &App) -> Option<&Job> {
        self.jobs.iter().find(|(other, _)| other.as_ref() == app).map(|(_, job)| job)
    }

    fn job_mut(&mut self, app: &App) -> Option<&mut Job> {
        self.jobs.iter_mut().find(|(other, _)| other.as_ref() == app).map(|(_, job)| job)
    }

    fn ready(&self) -> Vec<(Arc<App>, Value)> {
        let ready = self.jobs.iter().filter(|(_, job)| job.state == JobState::Ready);
        ready.filter_map(|(app, job)| Some((app.clone(), job.release.as_ref()?.pin.clone()))).collect()
    }

    fn errors(&self) -> Vec<String> {
        self.jobs.iter().map(|(_, job)| job.error.clone()).filter(|error| !error.is_empty()).collect()
    }
}

/// What to build, and how.
#[derive(Default)]
pub struct Build<'a> {
    /// Of the flake, or store paths of derivations.
    pub attributes: Vec<String>,
    /// How to log.
    pub options: Vec<&'a str>,
    /// Takes the lines that it returns true for.
    pub on_line: Option<&'a mut dyn FnMut(&str) -> bool>,
}

/// Everything an update does to the computer around it. The defaults are the
/// real thing; tests put something harmless in their place.
pub trait Machine: Send + Sync {
    /// The profile of the installed system.
    fn profile(&self) -> PathBuf {
        PROFILE.into()
    }

    /// Whether less is free than `df` and Btrfs should say.
    fn short_of_space(&self, (free, guaranteed): (u64, u64)) -> bool {
        free_space(Path::new("/nix")).is_some_and(|now| now < free) || btrfs_free().is_some_and(|now| now < guaranteed)
    }

    fn latest(&self, app: &App) -> Result<String, SourceError> {
        app.latest()
    }

    fn resolve(&self, app: &App, version: &str) -> Result<Release, SourceError> {
        app.resolve(version)
    }

    fn download(&self, updater: &Updater, app: &Arc<App>, release: &Release, control: &Control) -> Result<(), Trouble> {
        updater.download(app, release, control)
    }

    /// The store path of the system that `tree` describes.
    fn evaluate(&self, updater: &Updater, tree: &Path) -> Outcome<String> {
        updater.evaluate(tree)
    }

    fn build(&self, updater: &Updater, tree: &Path, link: &Path, build: Build) -> Outcome<(bool, String)> {
        updater.build(tree, link, build)
    }

    fn diff(&self, system: &Path) -> String {
        let mut command = Command::new("nvd");
        command.args(["--color", "never", "diff"]).arg(resolved(&self.profile())).arg(system);
        process::run(&mut command).map_or(String::new(), |done| done.out)
    }

    fn next_boot(&self, system: &Path, modules: bool) -> Outcome<bool> {
        waits_for_boot(&resolved(&self.profile()), system, modules)
    }

    fn install(&self, updater: &Updater, system: &Path, next_boot: bool) -> Outcome<bool> {
        updater.install(system, next_boot)
    }

    /// Whether a system can only start with the next boot (system.rs).
    fn must_wait(&self, system: &Path) -> bool {
        crate::system::must_wait(system)
    }

    /// The Git address of the configuration on GitHub.
    fn address(&self, repo: &Path) -> Outcome<String> {
        // HTTPS: an SSH address may wait for a security key.
        Ok(format!("https://github.com/{}.git", crate::github::repo_name(repo)?))
    }

    /// Everything a system update downloads; the derivation of the new system.
    fn fetch_system(&self, upgrade: &crate::system::Upgrade, tree: &Path, ask: bool) -> Outcome<Option<String>> {
        upgrade.fetch(tree, ask)
    }

    /// Every installed package (change.rs).
    fn packages(&self, updater: &Updater, tree: &Path) -> Outcome<crate::change::Listing> {
        crate::change::packages(updater, tree)
    }
}

/// This computer.
pub struct Real;

impl Machine for Real {}

/// Whether the build must wait for a restart. A small change must never carry a
/// system upgrade along. `modules`: it updates a kernel module, which waits for
/// a restart.
fn waits_for_boot(current: &Path, system: &Path, modules: bool) -> Outcome<bool> {
    let differs = |part: &&str| resolved(&system.join(part)) != resolved(&current.join(part));
    let changed: Vec<&str> = ["kernel", "kernel-modules"].into_iter().filter(differs).collect();
    if modules && changed == ["kernel-modules"] {
        return Ok(true);
    }
    if !changed.is_empty() {
        return Err(failed("Your configuration already holds a newer system that is not installed; run the system update first"));
    }
    // Installed for the next boot already, e.g. a new NVIDIA driver.
    Ok(resolved(&current.join("kernel-modules")) != resolved(Path::new("/run/current-system/kernel-modules")))
}

/// Runs one update.
pub struct Updater {
    pub repo: PathBuf,
    emit: Emit,
    /// The command that makes another one run as root.
    privileged: Vec<String>,
    pub control: Control,
    pub state: PathBuf,
    pub machine: Arc<dyn Machine>,
    /// A system update: a changed core limit can wait for a long build.
    whole: bool,
    /// Where the mark of a running update is.
    turns: PathBuf,
    pub now: Mutex<Now>,
    changed: Condvar,
}

/// Only one update runs at a time. The folder goes away with this value.
pub struct Turn(PathBuf);

impl Drop for Turn {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

/// Seconds after which starting a package again is a waste.
const LONG_BUILD: Duration = Duration::from_secs(120);

impl Updater {
    pub fn new(repo: PathBuf, state: PathBuf, control: Control, machine: Arc<dyn Machine>, emit: Emit) -> Self {
        Updater { repo, emit, privileged: vec![SUDO.into()], control, state, machine, whole: false, turns: runtime_path(), now: Default::default(), changed: Condvar::new() }
    }

    pub fn privileged(mut self, command: &[&str]) -> Self {
        self.privileged = command.iter().map(|&word| word.into()).collect();
        self
    }

    #[cfg(test)]
    pub fn turns_in(mut self, folder: &Path) -> Self {
        self.turns = folder.into();
        self
    }

    pub fn whole(mut self) -> Self {
        self.whole = true;
        self
    }

    pub fn emit(&self, event: Event) {
        (self.emit)(event);
    }

    /// The names under which processes, logs and jobs are kept.
    pub fn now(&self) -> std::sync::MutexGuard<'_, Now> {
        hold(&self.now)
    }

    pub fn installing(&self) -> bool {
        self.now().installing
    }

    pub fn log(&self, line: String) {
        self.now().log.push(line);
    }

    /// Stop before installation; an installation is never interrupted.
    pub fn cancel(&self) -> bool {
        let now = self.now();
        if now.installing {
            return false;
        }
        self.control.stop();
        for process in now.started.iter().filter(|process| process.running()) {
            process.terminate();
        }
        true
    }

    /// End whatever still runs, after something else failed.
    pub fn end_processes(&self) {
        let now = self.now();
        for process in now.started.iter().filter(|process| !now.installing && process.running()) {
            process.terminate();
        }
    }

    /// Let a running build follow a changed core limit. Nix only takes it at the
    /// start, so the build starts again; finished packages stay. A package of a
    /// system update that was built for long is finished first unless `at_once`:
    /// starting it again would throw that time away. None when there is nothing
    /// to change.
    pub fn apply_cores(&self, at_once: bool) -> Option<Applied> {
        let mut now = self.now();
        now.cores_wait = false;
        if !now.builds() || self.control.cores() == now.build_cores {
            return None;
        }
        if self.whole
            && !at_once
            && let Some((path, since)) = now.at_work.iter().min_by_key(|(_, since)| *since).cloned()
            && since.elapsed() > LONG_BUILD
        {
            now.cores_wait = true;
            return Some(Applied::After(crate::system::piece_name(&path).into(), since.elapsed()));
        }
        now.interrupt();
        Some(Applied::Restarted)
    }

    /// Downloads wait where they are. Builds run in Nix's daemon and can only be
    /// stopped: finished packages stay, unfinished ones start over.
    pub fn pause(&self) {
        let mut now = self.now();
        self.control.pause();
        if now.builds() {
            now.interrupt();
        }
    }

    /// Cancelled, unless it is too late for that.
    pub fn check(&self) -> Outcome<()> {
        if self.control.stopped() && !self.installing() { Err(Stop::Cancelled) } else { Ok(()) }
    }

    /// Start a program so that cancelling ends it.
    pub fn start(&self, command: &mut Command) -> Outcome<(Child, Arc<Process>)> {
        self.check()?;
        let name = command.get_program().to_string_lossy().into_owned();
        let started = command.spawn().and_then(|child| Ok((Process::of(&child)?, child)));
        let (process, child) = started.map_err(|error| failed(format!("{name} could not be started: {error}")))?;
        let process = Arc::new(process);
        let mut now = self.now();
        now.started.retain(|other| other.running());
        now.started.push(process.clone());
        now.process = Some(process.clone());
        if self.control.stopped() && !now.installing {
            process.terminate();
        }
        Ok((child, process))
    }

    /// Run a command, collecting what it says; returns the exit code.
    pub fn run(&self, command: &mut Command, mut on_line: Option<&mut dyn FnMut(&str) -> bool>, stdin: &str) -> Outcome<i32> {
        command.stdin(given(stdin)?).stdout(Stdio::null()).stderr(Stdio::piped());
        let (mut child, _) = self.start(command)?;
        for line in child.stderr.take().into_iter().flat_map(lines) {
            if !on_line.as_mut().is_some_and(|take| take(&line)) {
                self.log(line.clone());
                self.emit(Event::Log(line));
            }
        }
        let code = process::code(child.wait()?);
        self.check()?;
        Ok(code)
    }

    /// Run a command for what it prints.
    pub fn query(&self, command: &mut Command, message: &str) -> Outcome<String> {
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let (child, _) = self.start(command)?;
        let output = child.wait_with_output()?;
        self.check()?;
        if !output.status.success() {
            return Err(failed_with(message, end(&process::lossy(output.stderr), 4000)));
        }
        Ok(process::lossy(output.stdout).trim().to_owned())
    }

    pub fn take_turn(&self) -> Outcome<Turn> {
        let path = self.turns.join(format!("nixos-smart-update-{}.lock", rustix::process::getuid().as_raw()));
        match fs::create_dir(&path) {
            Ok(()) => Ok(Turn(path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(failed_with("Another update is already running", format!("If none is, remove {}", path.display()))),
            Err(error) => Err(failed(format!("{} cannot be created: {error}", path.display()))),
        }
    }

    // ── The copy of the checkout ─────────────────────────────

    /// The exact output of a Git command.
    fn git(&self, folder: &Path, words: &[&str]) -> Outcome<Vec<u8>> {
        let output = Command::new("git").args(words).current_dir(folder).stdin(Stdio::null()).output();
        let output = output.map_err(|error| failed(format!("Git cannot be used in {}: {error}", folder.display())))?;
        if output.status.success() { Ok(output.stdout) } else { Err(failed_with(format!("Git cannot be used in {}", folder.display()), process::lossy(output.stderr))) }
    }

    /// Changes whenever what a rebuild of the checkout would see changes.
    pub fn fingerprint(&self) -> Outcome<Vec<u8>> {
        let mut seen = Vec::new();
        for words in [&["rev-parse", "HEAD"][..], &["ls-files", "-z"], &["diff", "HEAD", "--binary"]] {
            seen.extend(self.git(&self.repo, words)?);
        }
        let mut hasher = crate::download::Hasher::named("sha256").expect("a known algorithm");
        hasher.update(&seen);
        Ok(hasher.digest())
    }

    /// Copy the checkout as Nix sees it: tracked files, with their edits.
    pub fn stage(&self, target: &Path) -> Outcome<()> {
        if target.exists() {
            fs::remove_dir_all(target)?;
        }
        self.git(&self.repo, &["clone", "--quiet", "--shared", "--no-checkout", &self.repo.to_string_lossy(), &target.to_string_lossy()])?;
        let index = self.git(&self.repo, &["rev-parse", "--git-path", "index"])?;
        fs::copy(self.repo.join(std::ffi::OsStr::from_bytes(index.trim_ascii())), target.join(".git/index"))?;
        for name in self.git(&self.repo, &["ls-files", "-z"])?.split(|byte| *byte == 0).filter(|name| !name.is_empty()) {
            let name = Path::new(std::ffi::OsStr::from_bytes(name));
            let (source, copy) = (self.repo.join(name), target.join(name));
            let Ok(about) = source.symlink_metadata() else { continue };
            fs::create_dir_all(copy.parent().unwrap_or(target))?;
            if about.is_symlink() {
                std::os::unix::fs::symlink(fs::read_link(&source)?, &copy)?;
            } else if about.is_file() {
                fs::copy(&source, &copy)?;
                // Git then sees at a glance that the index still fits.
                let _ = File::options().append(true).open(&copy).and_then(|file| file.set_modified(about.modified()?));
            }
        }
        Ok(())
    }

    // ── Building and installing ──────────────────────────────

    pub fn require_space(&self, extra: u64) -> Outcome<()> {
        if self.machine.short_of_space((START_FREE.0 + extra, START_FREE.1)) {
            return Err(failed("There is not enough free space to update safely. Free some on the Clean Up page"));
        }
        Ok(())
    }

    /// Build the system, or something else, in `tree`; whether it worked, and
    /// the log.
    fn build(&self, tree: &Path, link: &Path, build: Build) -> Outcome<(bool, String)> {
        let cores = self.control.cores();
        let mark = {
            let mut now = self.now();
            now.build_cores = cores;
            now.log.len()
        };
        let mut command = Command::new("nix");
        command.arg("build").args(build.attributes.iter().map(|name| if name.starts_with('/') { name.clone() } else { format!(".#{name}") }));
        command.arg("--out-link").arg(link).args(["--no-update-lock-file", "--keep-going"]).current_dir(tree);
        if cores > 0 {
            command.args(["--cores", &cores.to_string()]);
        }
        command.args(if build.options.is_empty() { vec!["--print-build-logs"] } else { build.options });
        let (finished, wait) = channel::<()>();
        let (code, full) = std::thread::scope(|scope| {
            let watcher = scope.spawn(move || {
                while wait.recv_timeout(Duration::from_secs(2)) == Err(RecvTimeoutError::Timeout) {
                    if self.machine.short_of_space(STOP_FREE) {
                        if let Some(process) = &self.now().process {
                            process.terminate();
                        }
                        return true;
                    }
                }
                false
            });
            let code = self.run(&mut command, build.on_line, "");
            drop(finished);
            (code, watcher.join().unwrap_or(false))
        });
        if full {
            return Err(failed("The build was stopped because the disk was filling up; nothing was changed"));
        }
        Ok((code? == 0, self.now().log[mark..].join("\n")))
    }

    /// Build the system that `tree` describes.
    fn build_system(&self, tree: &Path, link: &Path) -> Outcome<(bool, String)> {
        self.machine.build(self, tree, link, Build { attributes: vec![SYSTEM_ATTR.clone()], ..Build::default() })
    }

    fn evaluate(&self, tree: &Path) -> Outcome<String> {
        let mut command = Command::new("nix");
        command.args(["eval", "--raw", &format!(".#{}.outPath", *SYSTEM_ATTR), "--no-update-lock-file"]).current_dir(tree);
        self.query(&mut command, "Your configuration has an error; fix it before updating")
    }

    /// From here on nothing can be cancelled.
    pub fn begin_installing(&self) -> Outcome<()> {
        let mut now = self.now();
        if self.control.stopped() {
            return Err(Stop::Cancelled);
        }
        now.installing = true;
        Ok(())
    }

    /// Activate the finished build. Fails unless it became the system; false
    /// when some service did not start again.
    fn install(&self, system: &Path, next_boot: bool) -> Outcome<bool> {
        if free_space(Path::new("/boot")).is_some_and(|free| free < BOOT_FREE) {
            return Err(failed("/boot is almost full; remove old system versions first"));
        }
        self.begin_installing()?;
        self.emit(Event::Installing);
        let mut words = self.privileged.clone();
        words.extend(ROOT_ENV.map(str::to_owned));
        words.extend(["/run/current-system/sw/bin/nixos-rebuild", if next_boot { "boot" } else { "switch" }, "--no-reexec", "--store-path"].map(str::to_owned));
        words.push(system.to_string_lossy().into_owned());
        let code = self.run(&mut process::command(&words), None, "")?;
        // The profile moves before services restart: past that point the new
        // system is installed even when a service failed.
        if resolved(&self.machine.profile()) != system {
            if self.privileged[0] == PKEXEC && code == DISMISSED {
                return Err(Stop::Cancelled);
            }
            return Err(failed_with("The update could not be installed; nothing was changed", tail(&self.now().log)));
        }
        Ok(code == 0)
    }

    // ── Apps ─────────────────────────────────────────────────

    /// Let one more app join. False once the downloads are over.
    pub fn add(self: &Arc<Self>, app: &Arc<App>) -> bool {
        let control = {
            let mut now = self.now();
            if !now.open || now.job(app).is_some_and(|job| matches!(job.state, JobState::Active | JobState::Ready)) {
                return false;
            }
            let job = Job { control: self.control.child(), state: JobState::Active, release: None, error: String::new() };
            let control = job.control.clone();
            match now.job_mut(app) {
                Some(old) => *old = job,
                None => now.jobs.push((app.clone(), job)),
            }
            control
        };
        let (updater, app) = (self.clone(), app.clone());
        std::thread::spawn(move || updater.fetch(&app, &control));
        true
    }

    pub fn job(&self, app: &App) -> Option<Job> {
        self.now().job(app).cloned()
    }

    /// Take one app out. False when it is too late for that.
    pub fn cancel_app(&self, app: &Arc<App>) -> bool {
        {
            let mut now = self.now();
            let going = |job: &Job| matches!(job.state, JobState::Active | JobState::Ready);
            let Some(job) = now.job(app).filter(|job| going(job)).cloned() else { return true };
            if !now.open && !now.jobs.iter().any(|(other, job)| other != app && going(job)) {
                drop(now);
                return self.cancel();
            }
            if job.state == JobState::Active {
                job.control.stop(); // `fetch` reports the end
                return true;
            }
            if !now.open && !now.building {
                return false;
            }
            if let Some(job) = now.job_mut(app) {
                job.state = JobState::Cancelled;
            }
            if let Some(process) = now.process.as_ref().filter(|_| now.building) {
                process.terminate(); // built again without this app
            }
            self.changed.notify_all();
        }
        self.emit(Event::Cancelled(app.clone()));
        true
    }

    /// Find and download one app; a failure stays with that app.
    fn fetch(&self, app: &Arc<App>, control: &Control) {
        let work = || -> Outcome<Release> {
            control.enter(|| self.emit(Event::Waiting(app.clone())))?;
            self.emit(Event::Checking(app.clone()));
            let release = self.release(app)?;
            control.check()?;
            let result = self.machine.download(self, app, &release, control);
            result.map_err(|trouble| match trouble {
                Trouble::Stopped => Stop::Cancelled,
                trouble => failed(format!("{} could not be downloaded: {trouble}", app.name)),
            })?;
            Ok(release)
        };
        // A waiting update must always hear the end.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| Err(failed(format!("{}: the program made a mistake", app.name))));
        control.leave();
        let mut now = self.now();
        let (state, event) = match result {
            _ if control.stopped() => (JobState::Cancelled, Event::Cancelled(app.clone())),
            Err(Stop::Cancelled) => (JobState::Cancelled, Event::Cancelled(app.clone())),
            Ok(release) => {
                if let Some(job) = now.job_mut(app) {
                    job.release = Some(release);
                }
                (JobState::Ready, Event::Downloaded(app.clone()))
            }
            Err(Stop::Failed(error)) => {
                if let Some(job) = now.job_mut(app) {
                    job.error.clone_from(&error.message);
                }
                (JobState::Failed, Event::Failed(app.clone(), error.message))
            }
        };
        if let Some(job) = now.job_mut(app) {
            job.state = state;
        }
        self.emit(event);
        self.changed.notify_all();
    }

    /// Bring the files of a release into the store.
    pub fn download(&self, app: &Arc<App>, release: &Release, control: &Control) -> Result<(), Trouble> {
        let folder = self.state.join("downloads");
        let mut files = release.downloads.clone();
        for file in &mut files {
            file.size = file.size.or_else(|| sources::remote_size(&file.url));
        }
        let total = Some(files.iter().filter_map(|file| file.size).sum()).filter(|total| *total > 0);
        let mut finished = 0;
        for file in &files {
            let mut report = |progress: Progress| self.emit(Event::Downloading(Some(app.clone()), Progress { done: finished + progress.done, total, ..progress }));
            report(Progress { state: Transfer::Downloading, done: partial_size(file, &app.id, &folder), total, speed: 0.0, wait: 0 });
            fetch_to_store(file, &app.id, &folder, control, &mut report)?;
            finished += file.size.unwrap_or(0);
        }
        Ok(())
    }

    fn release(&self, app: &App) -> Outcome<Release> {
        let named = |error: SourceError| failed(format!("{}: {error}", app.name));
        let pins = read_pins(&self.repo)?;
        let pin = pins.get(&app.id).ok_or_else(|| failed(format!("{} has no version in your configuration", app.name)))?;
        let latest = self.machine.latest(app).map_err(named)?;
        if is_newer(&latest, pinned_version(pin)) {
            return self.machine.resolve(app, &latest).map_err(named);
        }
        let installed = installed_versions(&self.repo, &self.machine.profile())?;
        if installed.get(&app.id).is_some_and(|installed| is_newer(pinned_version(pin), installed)) {
            return Ok(Release { pin: pin.clone(), downloads: Vec::new() }); // pinned but not installed yet
        }
        Err(failed(format!("{} is already up to date", app.name)))
    }

    /// Start the downloads, side by side; others can join from now on.
    fn begin(self: &Arc<Self>, apps: &[Arc<App>]) {
        self.control.share_slots(PARALLEL);
        self.now().open = !self.control.stopped();
        for app in apps {
            self.add(app);
        }
    }

    /// Wait for the downloads. Nobody joins afterwards.
    fn end(&self) {
        let going = |now: &mut Now| now.jobs.iter().any(|(_, job)| job.state == JobState::Active);
        hold_while(&self.changed, self.now(), going).open = false;
    }

    fn collect(&self) -> Outcome<()> {
        self.end();
        self.check()?;
        let now = self.now();
        match (now.ready().is_empty(), now.errors()) {
            (false, _) => Ok(()),
            (true, errors) if errors.is_empty() => Err(Stop::Cancelled),
            (true, errors) => Err(failed(errors.join("\n"))),
        }
    }

    /// Build with every app that is ready and builds; their pins, and the apps
    /// that did not.
    fn build_apps(&self, tree: &Path, link: &Path, before: &Pins) -> Outcome<(Vec<(Arc<App>, Value)>, Vec<Arc<App>>)> {
        let mut broken_ones: Vec<Arc<App>> = Vec::new();
        loop {
            let (pins, jobs) = {
                let mut now = self.now();
                (now.building, now.interrupted) = (true, false);
                let mut pins = now.ready();
                pins.retain(|(app, _)| !broken_ones.contains(app));
                (pins, now.jobs.iter().map(|(app, _)| app.clone()).collect::<Vec<_>>())
            };
            if pins.is_empty() {
                return Err(Stop::Cancelled);
            }
            let pin_of = |app: &Arc<App>| pins.iter().find(|(other, _)| other == app).map(|(_, pin)| pin).or_else(|| before.get(&app.id)).cloned();
            write_pins(tree, &jobs.into_iter().map(|app| (app.clone(), pin_of(&app))).collect())?;
            let (worked, log) = self.build_system(tree, link)?;
            {
                let mut now = self.now();
                // One was cancelled meanwhile, or the build has to start again.
                if pins.iter().any(|(app, _)| now.job(app).is_none_or(|job| job.state != JobState::Ready)) || now.interrupted && !worked {
                    continue;
                }
                now.building = false;
            }
            if worked {
                return Ok((pins, broken_ones));
            }
            let apps: Vec<Arc<App>> = pins.iter().map(|(app, _)| app.clone()).collect();
            let broken = blame(&apps, &log);
            if !broken_ones.is_empty() && broken.is_empty() {
                return Err(failed_with("The system did not build; nothing was changed", end(&log, 8000)));
            }
            if broken.is_empty() || broken.len() == apps.len() {
                let names: Vec<&str> = if broken.is_empty() { &apps } else { &broken }.iter().map(|app| app.name.as_str()).collect();
                return Err(failed_with(format!("{} did not build; nothing was changed", names.join(", ")), end(&log, 8000)));
            }
            broken_ones.extend(broken);
        }
    }

    /// Update the apps. Returns the installed Plan.
    pub fn update(self: &Arc<Self>, apps: &[Arc<App>], confirm: &dyn Fn(&Plan) -> bool) -> Outcome<Plan> {
        let _turn = self.take_turn()?;
        let work = tempfile::Builder::new().prefix("nixbox-").tempdir()?;
        let result = self.update_in(work.path(), apps, confirm);
        for child in self.control.children() {
            child.stop();
        }
        self.end();
        result
    }

    fn update_in(self: &Arc<Self>, work: &Path, apps: &[Arc<App>], confirm: &dyn Fn(&Plan) -> bool) -> Outcome<Plan> {
        self.require_space(0)?;
        let profile = self.machine.profile();
        let (before, installed) = (read_pins(&self.repo)?, installed_versions(&self.repo, &profile)?);
        self.begin(apps);
        let tree = work.join("checkout");
        self.stage(&tree)?;

        // What the checkout builds without these updates, evaluated while the
        // downloads run: config edits that are not active yet would be installed
        // along with them.
        let pending = std::thread::scope(|scope| {
            let baseline = scope.spawn(|| self.machine.evaluate(self, &tree));
            let collected = self.collect();
            match collected {
                Ok(()) => self.emit(Event::Preparing),
                Err(_) => self.end_processes(),
            }
            let baseline = baseline.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            collected?;
            Ok::<_, Stop>(Path::new(&baseline?) != resolved(&profile))
        })?;

        self.emit(Event::Building(None));
        let link = work.join("system");
        let (pins, broken) = self.build_apps(&tree, &link, &before)?;

        let system = resolved(&link);
        let next_boot = self.machine.next_boot(&system, pins.iter().any(|(app, _)| app.kernel_module))?;
        let diff = self.machine.diff(&system);
        let updated: Vec<Arc<App>> = pins.iter().map(|(app, _)| app.clone()).collect();
        let old = |app: &App| installed.get(&app.id).cloned().unwrap_or_default();
        let plan = Plan {
            updates: pins.iter().map(|(app, pin)| (app.clone(), old(app), pinned_version(pin).to_owned())).collect(),
            failed: broken,
            other_changes: other_changes(&diff, &updated),
            pending_edits: pending,
            next_boot,
            diff,
            skipped: self.now().errors(),
        };
        if !confirm(&plan) {
            return Err(Stop::Cancelled);
        }
        let current = resolved(&profile);
        let clean = self.machine.install(self, &system, next_boot)?;
        write_pins(&self.repo, &pins.iter().map(|(app, pin)| (app.clone(), Some(pin.clone()))).collect())?;
        let mut event = history::Event::new(history::Kind::Update, plan.updates.iter().map(|(app, old, new)| (app.name.clone(), old.clone(), new.clone())).collect());
        (event.before, event.after) = (current.to_string_lossy().into(), system.to_string_lossy().into());
        let moved = pins.iter().filter_map(|(app, pin)| Some((app, before.get(&app.id)?, pin))).filter(|(_, old, new)| old != new);
        event.pins = moved.map(|(app, old, new)| (app.id.clone(), history::pair(old.clone(), new.clone()))).collect();
        history::record(&self.state, event);
        if !clean {
            return Err(unclean("Updated", &self.now().log));
        }
        Ok(plan)
    }
}

/// A text for a program to read. In a file, because a program that does not
/// read all of it would leave a pipe hanging.
pub fn given(text: &str) -> io::Result<Stdio> {
    if text.is_empty() {
        return Ok(Stdio::null());
    }
    let mut file = tempfile::tempfile()?;
    file.write_all(text.as_bytes())?;
    file.rewind()?;
    Ok(file.into())
}

/// A file for what a program says, and how to read it afterwards.
pub fn taken() -> io::Result<(Stdio, impl FnOnce() -> String)> {
    let mut file = tempfile::tempfile()?;
    let written = file.try_clone()?.into();
    Ok((written, move || {
        let mut text = Vec::new();
        let _ = file.rewind().and_then(|()| file.read_to_end(&mut text));
        process::lossy(text)
    }))
}

/// Names of the apps, each once.
pub fn unique(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    names.into_iter().filter(|name| seen.insert(name.clone())).collect()
}
