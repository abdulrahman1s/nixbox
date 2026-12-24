//! The full system update, to a commit of the configuration's branch on
//! GitHub: the newest one CI put in the cache (github.rs), or one that a
//! background job of the user's downloaded already.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, LazyLock};
use std::time::Instant;

use serde_json::Value;

use crate::download::Progress;
use crate::engine::{self, Build, Event, Outcome, Piece, SYSTEM_ATTR, Stop, UpdateError, Updater, failed, failed_with, resolved};
use crate::nixcache::{self, Archive, Details, Mirror};
use crate::planning::{self, Step, Throttle};
use crate::settings::SETTINGS;
use crate::sources::{self, shared};
use crate::text::{captures, end, group, regex, thousands};
use crate::{github, history, json as js, process};

/// Such a job leaves two files here: `rev`, the commit, and `status`, lines of
/// since=<seconds> and message=<text>.
static PREFETCHED: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
    let folder = SETTINGS.system.as_ref()?.prefetched.as_ref()?;
    (!folder.is_empty()).then(|| folder.into())
});
const PULL: &str = include_str!("pull.zsh");
const BOOTED_MODULES: &str = "/run/booted-system/kernel-modules";

#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    /// NixOS version.
    pub installed: String,
    pub installed_date: String,
    /// The commit ready to install, None when up to date.
    pub rev: Option<String>,
    /// When it was prepared, 0 when that is not known.
    pub since: f64,
    pub summary: String,
    /// The installed system waits for a restart.
    pub restart: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub changes: Vec<String>,
    /// It cannot be switched to while running.
    pub next_boot: bool,
    /// A new kernel; the running one stays until a restart.
    pub restart: bool,
    pub diff: String,
}

/// What is left to do for an update.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fetch {
    /// Bytes left to download.
    pub size: u64,
    /// Packages to build here.
    pub builds: usize,
}

fn read(file: &Path) -> String {
    fs::read_to_string(file).unwrap_or_default().trim().to_owned()
}

fn left(name: &str) -> String {
    PREFETCHED.as_ref().map_or(String::new(), |folder| read(&folder.join(name)))
}

/// The commit that a background job has downloaded.
pub fn prefetched() -> Option<String> {
    Some(left("rev")).filter(|rev| !rev.is_empty())
}

/// `wanted`: the commit to install instead of the prefetched one.
pub fn status(repo: &Path, wanted: Option<&str>) -> Status {
    status_of(repo, wanted, prefetched(), &left("status"), &engine::system_profile())
}

fn status_of(repo: &Path, wanted: Option<&str>, waiting: Option<String>, told: &str, profile: &Path) -> Status {
    let version = read(&profile.join("nixos-version"));
    let date = captures(regex!(r"\.(\d{4})(\d\d)(\d\d)\.(\w+)"), &version);
    let state: HashMap<&str, &str> = told.lines().filter_map(|line| line.split_once('=')).collect();
    let mut rev = wanted.map(str::to_owned).or_else(|| waiting.clone());
    if let Some(wanted) = &rev
        && process::git(repo, &["merge-base", "--is-ancestor", wanted, "HEAD"]).is_ok_and(|done| done.worked())
    {
        // Pulled by hand but not installed: the lock is ahead of the system.
        let lock: Value = serde_json::from_str(&read(&repo.join("flake.lock"))).unwrap_or_default();
        let nodes = &lock["nodes"];
        let node = nodes[js::text(&lock, "root")]["inputs"]["nixpkgs"].as_str().unwrap_or_default();
        let locked = js::text(&nodes[node]["locked"], "rev");
        if locked.is_empty() || date.as_ref().is_none_or(|date| locked.starts_with(group(date, 4))) {
            rev = None;
        }
    }
    let theirs = rev == waiting;
    // The remark on local packages is about the prefetch, not the update.
    let message = state.get("message").copied().unwrap_or_default();
    let summary = message.split(" The working tree").next().unwrap_or_default().split(" Some local").next().unwrap_or_default();
    Status {
        installed: version.split(".2").next().filter(|version| !version.is_empty()).unwrap_or("unknown").into(),
        installed_date: date.map_or(String::new(), |date| format!("{}-{}-{}", group(&date, 1), group(&date, 2), group(&date, 3))),
        since: state.get("since").and_then(|since| since.trim().parse().ok()).filter(|_| theirs).unwrap_or(0.0),
        summary: if theirs { summary.into() } else { String::new() },
        restart: waits_for_restart(profile),
        rev,
    }
}

/// Whether the running kernel is not the one of a system.
fn waits_for_restart(system: &Path) -> bool {
    let booted = Path::new(BOOTED_MODULES);
    booted.exists() && resolved(&system.join("kernel-modules")) != resolved(booted)
}

/// Version of the NVIDIA module in a system.
fn nvidia_version(system: &Path, modinfo: &dyn Fn(&Path) -> String) -> Option<String> {
    let mut folders = vec![resolved(&system.join("kernel-modules/lib/modules"))];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(path);
            } else if ["nvidia.ko", "nvidia.ko.xz", "nvidia.ko.zst", "nvidia.ko.gz"].contains(&name.as_str()) {
                // Not its signature in nvidia.ko.cer.
                let version = modinfo(&path);
                if !version.is_empty() {
                    return Some(version);
                }
            }
        }
    }
    None
}

/// Whether a system can only start with the next boot: NVIDIA's libraries only
/// talk to a kernel module of their own version.
pub fn must_wait(system: &Path) -> bool {
    let modinfo = |file: &Path| process::run(Command::new("modinfo").args(["-F", "version"]).arg(file)).map_or(String::new(), |done| done.out.trim().to_owned());
    let loaded = read(Path::new("/sys/module/nvidia/version"));
    !loaded.is_empty() && nvidia_version(system, &modinfo).is_some_and(|coming| coming != loaded)
}

type Agree = Box<dyn Fn(Fetch) -> bool + Send + Sync>;

/// One system update.
pub struct Upgrade {
    pub updater: Arc<Updater>,
    /// The commit to install, None for the prefetched one.
    rev: Option<String>,
    /// Asked once the download size is known.
    agree: Agree,
    throttle: Throttle,
}

impl Upgrade {
    /// `updater` is one for the `whole` system.
    pub fn new(updater: Arc<Updater>, rev: Option<String>, agree: Agree) -> Self {
        Upgrade { updater, rev, agree, throttle: Throttle::default() }
    }

    fn report(&self, step: Step, fraction: f64, text: String) {
        self.throttle.report(&self.updater, step, fraction, text);
    }

    /// Bring `repo` to the commit, merging local edits (pull.zsh). Never
    /// interrupted halfway.
    fn pull(&self, repo: &Path, lock: Option<&Path>) -> Outcome<()> {
        let up = &self.updater;
        up.check()?;
        let mine = engine::read_pins(repo)?;
        let address = up.machine.address(&up.repo)?;
        let rev = self.rev.clone().or_else(prefetched).unwrap_or_default();
        let mut command = Command::new("zsh");
        command.args(["-f", "-c", PULL, "pull.zsh", &address, github::branch(), shared()]).arg(repo).arg(lock.unwrap_or(Path::new(""))).arg(rev);
        let done = process::run(&mut command).map_err(|error| failed(format!("zsh could not be started: {error}")))?;
        for line in done.out.lines().chain(done.err.lines()) {
            up.log(line.to_owned());
        }
        if !done.worked() {
            let reason = done.err.trim();
            return Err(failed_with("The update could not be combined with your configuration; nothing was changed", reason.strip_prefix("pull: ").unwrap_or(reason)));
        }
        keep_apps(repo, &mine)
    }

    fn plan_fetch(&self, tree: &Path) -> Outcome<(nixcache::DryRun, Option<String>)> {
        // Of a lock file that is no good, the evaluation says what is wrong.
        let wanted = planning::inputs(&serde_json::from_str(&read(&tree.join("flake.lock"))).unwrap_or_default());
        let report = |step, fraction, text| self.report(step, fraction, text);
        planning::fetch_sources(&self.updater, &wanted, &report)?;
        let found = planning::evaluate(&self.updater, tree, &report)?;
        if !found.worked {
            return Err(failed_with("The new versions do not work with your configuration; nothing was changed", end(&found.text, 4000)));
        }
        Ok((nixcache::parse_dry_run(&found.text), found.derivation))
    }

    /// Download what the update needs. Returns the derivation of the system.
    pub fn fetch(&self, tree: &Path, ask: bool) -> Outcome<Option<String>> {
        let up = &self.updater;
        let (dry, derivation) = self.plan_fetch(tree)?;
        let mirror = Mirror::new(up.state.join("nix"));
        up.require_space(dry.download + dry.unpacked)?;
        // Asked first: looking up thousands of packages takes a while.
        if ask && !(self.agree)(Fetch { size: dry.download.saturating_sub(mirror.size()), builds: dry.builds }) {
            return Err(Stop::Cancelled);
        }
        let looked = |done: usize, total: usize| {
            let text = format!("{} of {} packages", thousands(done as u64), thousands(total as u64));
            self.report(Step::Lookup, done as f64 / total.max(1) as f64, text);
        };
        let mut archives = if dry.paths.is_empty() { Vec::new() } else { nixcache::locate(&dry.paths, &up.control, &looked)? };
        // Largest first keeps the lanes busy to the end.
        archives.sort_by_key(|archive| std::cmp::Reverse(archive.download.size));
        let piece = |path: &str, size, build, details| Piece { path: path.into(), name: piece_name(path).into(), size, build, details };
        let downloads = archives.iter().map(|archive| piece(&archive.path, archive.download.size.unwrap_or(0), false, archive.details()));
        up.emit(Event::Board(downloads.chain(dry.derivations.iter().map(|path| piece(path, 0, true, Details::default()))).collect()));
        if !archives.is_empty() {
            let report = |progress: Progress| up.emit(Event::Downloading(None, progress));
            let bad = mirror.fetch(&archives, &up.control, &report, &|paths, fraction| up.emit(Event::Pieces(paths.to_vec(), fraction)));
            let bad = bad.map_err(|trouble| match Stop::from(trouble) {
                Stop::Failed(error) => failed(format!("The download failed: {}", error.message)),
                stop => stop,
            })?;
            up.emit(Event::Importing);
            // Nix gets the bad ones itself, once what they need is there.
            let late = nixcache::after(&archives, &bad);
            let (apart, fine): (Vec<&Archive>, Vec<&Archive>) = archives.iter().partition(|archive| late.contains(&archive.path) || bad.contains(&archive.path));
            self.import(&mirror, &fine)?;
            if !bad.is_empty() {
                up.run(Command::new("nix-store").arg("--realise").args(&bad), None, "")?;
                self.import(&mirror, &apart.into_iter().filter(|archive| late.contains(&archive.path)).collect::<Vec<_>>())?;
            }
        }
        mirror.clear();
        Ok(derivation)
    }

    fn import(&self, mirror: &Mirror, archives: &[&Archive]) -> Outcome<()> {
        if archives.is_empty() {
            return Ok(());
        }
        let paths: String = archives.iter().map(|archive| archive.path.clone() + "\n").collect();
        if self.updater.run(&mut mirror.command(archives)?, None, &paths)? != 0 {
            // `nix build` fetches whatever is still missing.
            self.updater.log("The downloaded files could not be imported.".into());
        }
        Ok(())
    }

    /// Build until it is done, over pauses and changed limits.
    fn build(&self, tree: &Path, link: &Path, attributes: &[String]) -> Outcome<(bool, String)> {
        let up = &self.updater;
        loop {
            {
                let mut now = up.now();
                (now.building, now.interrupted, now.cores_wait) = (true, false, false);
                now.at_work.clear();
            }
            if !up.control.paused() {
                let mut progress = Progresses::new(up);
                let build = Build { attributes: attributes.to_vec(), options: vec!["--log-format", "internal-json", "-v"], on_line: Some(&mut |line| progress.line(line)) };
                let result = up.machine.build(up, tree, link, build);
                let mut now = up.now();
                now.building = false;
                let (worked, log) = result?;
                if worked || !now.interrupted {
                    return Ok((worked, log));
                }
            }
            if up.control.paused() {
                up.emit(Event::Paused);
                up.control.wait_while_paused();
            }
            up.check()?;
            up.emit(Event::Building(None));
        }
    }

    /// Install the system of the commit.
    pub fn run(&self, confirm: &dyn Fn(&Plan) -> bool) -> Outcome<Plan> {
        let up = &self.updater;
        let profile = up.machine.profile();
        let _turn = up.take_turn()?;
        let work = tempfile::Builder::new().prefix("system-update-").tempdir()?;
        up.require_space(0)?;
        let (tree, link) = (work.path().join("checkout"), work.path().join("system"));
        let mut ask = true;
        let seen = loop {
            self.report(Step::Merge, 0.0, String::new());
            let seen = up.fingerprint()?;
            up.stage(&tree)?;
            self.pull(&tree, None)?;
            let derivation = up.machine.fetch_system(self, &tree, ask)?;
            ask = false;
            up.emit(Event::Building(None));
            let (worked, log) = self.build(&tree, &link, &target(derivation.as_deref()))?;
            if !worked {
                return Err(failed_with("The update did not build; nothing was changed", end(&log, 8000)));
            }
            // Edits made meanwhile belong in the new system too.
            if up.fingerprint()? == seen {
                break seen;
            }
        };

        let (system, current) = (resolved(&link), resolved(&profile));
        let diff = up.machine.diff(&system);
        let plan = Plan { changes: engine::other_changes(&diff, &[]), next_boot: up.machine.must_wait(&system), restart: waits_for_restart(&system), diff };
        let mut clean = true;
        if system == current {
            up.begin_installing()?;
        } else {
            if !confirm(&plan) {
                return Err(Stop::Cancelled);
            }
            // Nothing below may see a checkout other than the one built.
            if up.fingerprint()? != seen {
                return Err(failed("Your configuration changed while the question was open; nothing was installed. Start again"));
            }
            clean = up.machine.install(up, &system, plan.next_boot)?;
            let mut event = history::Event::new(history::Kind::System, Vec::new());
            (event.before, event.after) = (current.to_string_lossy().into(), system.to_string_lossy().into());
            history::record(&up.state, event);
        }
        self.pull(&up.repo, Some(&tree.join("flake.lock"))).map_err(|stop| match stop {
            Stop::Failed(UpdateError { message, details, .. }) => failed_with(
                "Installed, but your configuration folder could not follow. A rebuild would go back to the old versions until it does",
                if details.is_empty() { message } else { details },
            ),
            stop => stop,
        })?;
        if !clean {
            return Err(engine::unclean("Updated", &up.now().log));
        }
        Ok(plan)
    }
}

/// Apps that have their own Update button stay at their version. One whose pin
/// has new fields goes along: its package needs those.
fn keep_apps(repo: &Path, mine: &engine::Pins) -> Outcome<()> {
    let fields = |pin: &Value| {
        let mut names: Vec<String> = pin.as_object().into_iter().flat_map(|pin| pin.keys().cloned()).collect();
        names.sort();
        names
    };
    sources::register(repo);
    let now = engine::read_pins(repo)?;
    let kept = sources::apps().into_iter().filter(|app| !app.hidden).filter_map(|app| {
        let (old, new) = (mine.get(&app.id)?, now.get(&app.id)?);
        (old != new && fields(old) == fields(new)).then(|| (app, Some(old.clone())))
    });
    engine::write_pins(repo, &kept.collect())
}

/// What to build: the evaluated system, so that the configuration is not read a
/// second time, unless a cleanup removed it meanwhile.
fn target(derivation: Option<&str>) -> Vec<String> {
    match derivation {
        Some(derivation) if Path::new(derivation).exists() => vec![format!("{derivation}^out")],
        _ => vec![SYSTEM_ATTR.clone()],
    }
}

/// Follows Nix's log of a build.
struct Progresses<'a> {
    updater: &'a Updater,
    kinds: HashMap<u64, u64>,
    building: HashMap<u64, String>,
    finished: u64,
}

impl<'a> Progresses<'a> {
    fn new(updater: &'a Updater) -> Self {
        Progresses { updater, kinds: HashMap::new(), building: HashMap::new(), finished: 0 }
    }

    /// Whether the line was one of Nix's events.
    fn line(&mut self, line: &str) -> bool {
        let Some(event) = planning::event(line) else { return false };
        let up = self.updater;
        let (id, kind) = (event["id"].as_u64().unwrap_or_default(), event["type"].as_u64());
        let text = || event["fields"][0].as_str().unwrap_or_default().to_owned();
        match js::text(&event, "action") {
            "start" => {
                self.kinds.insert(id, kind.unwrap_or_default());
                if kind == Some(planning::BUILD) {
                    self.building.insert(id, text());
                    up.now().at_work.push((text(), Instant::now()));
                    up.emit(Event::Pieces(vec![text()], 0.0));
                }
            }
            "stop" => {
                self.kinds.remove(&id);
                if let Some(path) = self.building.remove(&id) {
                    up.now().at_work.retain(|(other, _)| *other != path);
                    up.emit(Event::Pieces(vec![path], 1.0));
                }
            }
            "result" if kind == Some(planning::PROGRESS) && self.kinds.get(&id) == Some(&planning::BUILDS) => {
                let number = |place: usize| event["fields"][place].as_u64().unwrap_or(0);
                let (done, expected) = (number(0), number(1));
                if expected > 0 {
                    up.emit(Event::Building(Some((done, expected))));
                }
                if done > self.finished && up.now().cores_wait {
                    up.apply_cores(true);
                }
                self.finished = done;
            }
            // A line of a build log.
            "result" if kind == Some(planning::LOG_LINE) => up.log(text()),
            "msg" if planning::is_important(&event) => up.log(planning::plain(js::text(&event, "msg"))),
            _ => (),
        }
        true
    }
}

pub fn piece_name(path: &str) -> &str {
    let name = nixcache::name(path);
    name.strip_suffix(".drv").unwrap_or(name)
}

pub fn age(since: f64) -> String {
    match ((history::now() - since) / 86400.0).floor() {
        ..1.0 => "today".into(),
        1.0 => "yesterday".into(),
        days => format!("{days} days ago"),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::change::tests::{ALONE, commit};
    use crate::download::Control;
    use crate::engine::{Applied, Machine};
    use crate::hold;
    use crate::process::git;

    /// A checkout with edits of its own, and the branch on GitHub it follows.
    struct Pair {
        folder: tempfile::TempDir,
        theirs: PathBuf,
        mine: PathBuf,
        _alone: std::sync::MutexGuard<'static, ()>,
    }

    fn pins(versions: &[(&str, &str)]) -> String {
        json!(versions.iter().map(|(name, version)| ((*name).to_owned(), json!({"version": version}))).collect::<serde_json::Map<_, _>>()).to_string() + "\n"
    }

    fn told(folder: &Path, words: &[&str]) -> String {
        let done = git(folder, &[&["-c", "user.name=t", "-c", "user.email=t"], words].concat()).unwrap();
        assert!(done.worked(), "{words:?}: {}", done.err);
        done.out.trim().into()
    }

    fn write(root: &Path, files: &[(&str, &str)]) {
        for (name, text) in files {
            fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            fs::write(root.join(name), text).unwrap();
        }
    }

    impl Pair {
        fn new() -> Self {
            let alone = hold(&ALONE);
            let folder = tempfile::tempdir().unwrap();
            let (theirs, mine) = (folder.path().join("theirs"), folder.path().join("mine"));
            let lock = "{\"nodes\": {\"root\": {\"inputs\": {}}}}\n";
            write(&theirs, &[("a.nix", "1\n2\n3\n4\n5\n6\n7\n"), ("flake.lock", lock), (shared(), &pins(&[("x", "1"), ("y", "1"), ("z", "1")]))]);
            commit(&theirs);
            told(folder.path(), &["clone", "-q", &theirs.to_string_lossy(), &mine.to_string_lossy()]);
            Pair { folder, theirs, mine, _alone: alone }
        }

        fn publish(&self) -> String {
            write(&self.theirs, &[("a.nix", "1\n2\n3\n4\n5\n6\nseven\n"), (shared(), &pins(&[("x", "2"), ("y", "3"), ("z", "1")]))]);
            told(&self.theirs, &["add", "."]);
            told(&self.theirs, &["commit", "-qm", "two"]);
            told(&self.theirs, &["rev-parse", "HEAD"])
        }

        fn pull(&self, rev: &str, branch: &str, versions: &str) -> process::Done {
            process::run(Command::new("zsh").args(["-f", "-c", PULL, "pull.zsh"]).arg(&self.theirs).args([branch, versions]).arg(&self.mine).args(["", rev])).unwrap()
        }

        fn head(&self) -> String {
            told(&self.mine, &["rev-parse", "HEAD"])
        }

        fn text(&self) -> String {
            fs::read_to_string(self.mine.join("a.nix")).unwrap()
        }

        fn versions(&self, file: &str) -> Vec<(String, String)> {
            let found: Value = serde_json::from_str(&fs::read_to_string(self.mine.join(file)).unwrap()).unwrap();
            found.as_object().unwrap().iter().map(|(name, pin)| (name.clone(), js::text(pin, "version").to_owned())).collect()
        }
    }

    fn owned(versions: &[(&str, &str)]) -> Vec<(String, String)> {
        versions.iter().map(|(name, version)| ((*name).into(), (*version).into())).collect()
    }

    #[test]
    fn edits_are_merged() {
        let case = Pair::new();
        let rev = case.publish();
        write(&case.mine, &[("a.nix", "one\n2\n3\n4\n5\n6\n7\n"), (shared(), &pins(&[("x", "1.5"), ("y", "4"), ("z", "2")]))]);
        let done = case.pull(&rev, "main", shared());
        assert_eq!((done.code, done.err.as_str()), (0, ""));
        assert_eq!((case.head(), case.text()), (rev.clone(), "one\n2\n3\n4\n5\n6\nseven\n".into()));
        assert_eq!(case.versions(shared()), owned(&[("x", "2"), ("y", "4"), ("z", "2")]));
        assert!(case.pull(&rev, "main", shared()).worked()); // already there
    }

    #[test]
    fn a_versions_file_that_is_not_on_github_yet() {
        let case = Pair::new();
        let rev = case.publish();
        for staged in [false, true] {
            told(&case.mine, &["reset", "-q", "--hard", if staged { "HEAD~1" } else { "HEAD" }]);
            write(&case.mine, &[("mine.json", &pins(&[("x", "1")]))]);
            if staged {
                told(&case.mine, &["add", "mine.json"]);
            }
            let done = case.pull(&rev, "main", "mine.json");
            assert!(done.worked(), "{}", done.err);
            assert_eq!((case.head(), case.versions("mine.json")), (rev.clone(), owned(&[("x", "1")])));
        }
    }

    #[test]
    fn a_conflict_changes_nothing() {
        let case = Pair::new();
        let (rev, before) = (case.publish(), case.head());
        write(&case.mine, &[("a.nix", "1\n2\n3\n4\n5\n6\nmine\n")]);
        let done = case.pull(&rev, "main", shared());
        assert_eq!((done.code, case.head(), case.text()), (1, before, "1\n2\n3\n4\n5\n6\nmine\n".into()));
        assert!(done.err.contains("a.nix"));
    }

    #[test]
    fn refusals() {
        let case = Pair::new();
        let rev = case.publish();
        assert!(case.pull("main", "main", shared()).err.contains("not a commit"));
        assert!(case.pull(&rev, "trunk", shared()).err.contains("not trunk"));
        told(&case.mine, &["commit", "-q", "--allow-empty", "-m", "mine"]);
        assert!(case.pull(&rev, "main", shared()).err.contains("not on GitHub"));
    }

    type Step = Box<dyn FnMut(&Updater, &mut dyn FnMut(&str) -> bool) -> (bool, String) + Send>;

    /// A computer on which `builds` says how each build goes.
    struct Fake {
        folder: PathBuf,
        address: PathBuf,
        builds: Mutex<Step>,
        installs: AtomicUsize,
        order: Mutex<Vec<String>>,
    }

    impl Machine for Fake {
        fn profile(&self) -> PathBuf {
            self.folder.join("profile")
        }

        fn short_of_space(&self, _: (u64, u64)) -> bool {
            false
        }

        fn address(&self, _: &Path) -> Outcome<String> {
            Ok(self.address.to_string_lossy().into())
        }

        fn fetch_system(&self, _: &Upgrade, tree: &Path, _: bool) -> Outcome<Option<String>> {
            hold(&self.order).push(told(tree, &["rev-parse", "HEAD"]));
            Ok(None)
        }

        fn build(&self, updater: &Updater, _: &Path, link: &Path, build: Build) -> Outcome<(bool, String)> {
            assert_eq!(build.attributes, [SYSTEM_ATTR.clone()]);
            let answer = hold(&self.builds)(updater, build.on_line.unwrap());
            let _ = fs::remove_file(link);
            std::os::unix::fs::symlink(self.folder.join("new"), link)?;
            Ok(answer)
        }

        fn diff(&self, _: &Path) -> String {
            String::new()
        }

        fn must_wait(&self, _: &Path) -> bool {
            false
        }

        fn install(&self, updater: &Updater, _: &Path, _: bool) -> Outcome<bool> {
            updater.begin_installing()?;
            hold(&self.order).push(format!("install at {}", told(&updater.repo, &["rev-parse", "HEAD"])));
            self.installs.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        }
    }

    struct Run {
        upgrade: Upgrade,
        machine: Arc<Fake>,
        events: Arc<Mutex<Vec<Event>>>,
    }

    fn prepared(case: &Pair, rev: &str, builds: Step) -> Run {
        let folder = case.folder.path().to_owned();
        fs::create_dir_all(folder.join("new")).unwrap();
        let machine = Arc::new(Fake { folder: folder.clone(), address: case.theirs.clone(), builds: Mutex::new(builds), installs: AtomicUsize::new(0), order: Mutex::default() });
        let events: Arc<Mutex<Vec<Event>>> = Arc::default();
        let seen = events.clone();
        let updater = Updater::new(case.mine.clone(), folder.join("state"), Control::default(), machine.clone(), Arc::new(move |event| hold(&seen).push(event)));
        Run { upgrade: Upgrade::new(Arc::new(updater.turns_in(&folder).whole()), Some(rev.into()), Box::new(|_| true)), machine, events }
    }

    #[test]
    fn the_checkout_follows_only_after_installing() {
        let case = Pair::new();
        let (rev, before) = (case.publish(), case.head());
        let run = prepared(&case, &rev, Box::new(|_, _| (true, String::new())));
        assert_eq!(run.upgrade.run(&|_| false).unwrap_err(), Stop::Cancelled);
        assert_eq!((case.head(), run.machine.installs.load(Ordering::SeqCst)), (before.clone(), 0));
        run.upgrade.run(&|_| true).unwrap();
        assert_eq!(*hold(&run.machine.order), [rev.clone(), rev.clone(), format!("install at {before}")]);
        assert_eq!((case.head(), history::load(&run.upgrade.updater.state)[0].kind), (rev, history::Kind::System));
    }

    #[test]
    fn edits_made_during_the_build_are_built_too() {
        let case = Pair::new();
        let (rev, file, mut runs) = (case.publish(), case.mine.join("a.nix"), 0);
        let run = prepared(
            &case,
            &rev,
            Box::new(move |_, _| {
                runs += 1;
                if runs == 1 {
                    fs::write(&file, "one\n2\n3\n4\n5\n6\n7\n").unwrap();
                }
                (true, String::new())
            }),
        );
        run.upgrade.run(&|_| true).unwrap();
        assert_eq!(hold(&run.machine.order).len(), 3);
        assert_eq!(case.text(), "one\n2\n3\n4\n5\n6\nseven\n");
    }

    #[test]
    fn apps_with_their_own_update_stay() {
        // Hidden ones, and those whose package needs a new pin, go along.
        let case = Pair::new();
        let old = json!({"claude": {"version": "1", "sha256": "a"}, "codex": {"version": "1", "hash": "a"}, "chatgpt": {"version": "1", "hash": "a"}});
        let new = json!({"claude": {"version": "2", "sha256": "b"}, "codex": {"version": "2", "hash": "b", "more": "c"}, "chatgpt": {"version": "2", "hash": "b"}, "new": {"version": "1"}});
        write(&case.mine, &[(shared(), &new.to_string())]);
        keep_apps(&case.mine, old.as_object().unwrap()).unwrap();
        assert_eq!(case.versions(shared()), owned(&[("claude", "1"), ("codex", "2"), ("chatgpt", "2"), ("new", "1")]));
    }

    fn build(run: &Run) -> Outcome<(bool, String)> {
        run.upgrade.build(Path::new("/"), &run.machine.folder.join("system"), &[SYSTEM_ATTR.clone()])
    }

    #[test]
    fn pause_during_the_build() {
        let case = Pair::new();
        let mut runs = 0;
        let run = prepared(
            &case,
            "",
            Box::new(move |updater, _| {
                runs += 1;
                if runs == 1 {
                    let (mut child, process) = updater.start(Command::new("sleep").arg("20")).unwrap();
                    updater.pause();
                    child.wait().unwrap();
                    assert!(!process.running());
                    let control = updater.control.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(50));
                        control.resume();
                    });
                    return (false, "terminated".into());
                }
                (false, "broken".into())
            }),
        );
        assert_eq!(build(&run), Ok((false, "broken".into())));
        assert_eq!(*hold(&run.events), [Event::Paused, Event::Building(None)]);
    }

    #[test]
    fn a_new_core_limit_during_the_build() {
        // The build starts again with it, but a long package is finished first.
        let case = Pair::new();
        let (limits, mut runs) = (Arc::new(Mutex::new(Vec::new())), 0);
        let (seen, drv) = (limits.clone(), format!("/nix/store/{}-linux-7.4.drv", "a".repeat(32)));
        let step: Step = Box::new(move |updater, line| {
            runs += 1;
            let control = &updater.control;
            hold(&seen).push(control.cores());
            updater.now().build_cores = control.cores();
            let (mut child, process) = updater.start(Command::new("sleep").arg("20")).unwrap();
            let mut tell = |event: Value| assert!(line(&format!("@nix {event}")));
            let mut ended = move |worked: bool| {
                if worked {
                    child.kill().unwrap();
                }
                child.wait().unwrap();
                (worked, String::new())
            };
            if runs == 1 {
                assert_eq!(updater.apply_cores(false), None);
                control.set_cores(4);
                assert_eq!(updater.apply_cores(false), Some(Applied::Restarted));
                return ended(false);
            }
            tell(json!({"action": "start", "id": 1, "type": 104}));
            tell(json!({"action": "start", "id": 2, "type": 105, "fields": [drv]}));
            updater.now().at_work[0].1 -= Duration::from_secs(600);
            if runs == 2 {
                control.set_cores(8);
                assert!(matches!(updater.apply_cores(false), Some(Applied::After(name, time)) if name == "linux-7.4" && time.as_secs() == 600));
                tell(json!({"action": "result", "id": 1, "type": 105, "fields": [0, 5, 1, 0]}));
                assert!(process.running());
                tell(json!({"action": "stop", "id": 2}));
                tell(json!({"action": "result", "id": 1, "type": 105, "fields": [1, 5, 0, 0]}));
                return ended(false);
            }
            control.set_cores(2);
            assert!(updater.apply_cores(false).is_some());
            control.set_cores(8); // changed back
            assert_eq!(updater.apply_cores(false), None);
            tell(json!({"action": "result", "id": 1, "type": 105, "fields": [2, 5, 0, 0]}));
            assert!(process.running());
            ended(true)
        });
        let run = prepared(&case, "", step);
        assert_eq!(build(&run), Ok((true, String::new())));
        assert_eq!(*hold(&limits), [0, 4, 8]);
        assert!(!hold(&run.events).contains(&Event::Paused));
    }

    #[test]
    fn the_evaluated_system_is_built() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("x.drv");
        let name = file.to_string_lossy().into_owned();
        assert_eq!([target(None), target(Some(&name))], [[SYSTEM_ATTR.clone()], [SYSTEM_ATTR.clone()]]);
        fs::write(&file, "").unwrap();
        assert_eq!(target(Some(&name)), [format!("{name}^out")]);
    }

    #[test]
    fn build_progress() {
        let case = Pair::new();
        let run = prepared(&case, "", Box::new(|_, _| unreachable!()));
        let mut progress = Progresses::new(&run.upgrade.updater);
        let drv = format!("/nix/store/{}-tool-1.0.drv", "a".repeat(32));
        for event in [
            json!({"action": "start", "id": 1, "type": 104}),
            json!({"action": "result", "id": 1, "type": 105, "fields": [3, 10, 1, 0]}),
            json!({"action": "msg", "level": 0, "msg": "\u{1b}[31merror:\u{1b}[0m broken"}),
            json!({"action": "start", "id": 2, "type": 105, "fields": [drv, "", 1, 1]}),
            json!({"action": "stop", "id": 2}),
        ] {
            assert!(progress.line(&format!("@nix {event}")));
        }
        assert!(!progress.line("other text"));
        assert_eq!(*hold(&run.events), [Event::Building(Some((3, 10))), Event::Pieces(vec![drv.clone()], 0.0), Event::Pieces(vec![drv.clone()], 1.0)]);
        assert_eq!(piece_name(&drv), "tool-1.0");
        assert_eq!(run.upgrade.updater.now().log, ["error: broken"]);
    }

    #[test]
    fn the_signature_next_to_the_module() {
        let folder = tempfile::tempdir().unwrap();
        let modules = folder.path().join("kernel-modules/lib/modules/7.3/video");
        write(&modules, &[("nvidia.ko.cer", ""), ("nvidia.ko.xz", ""), ("nvidia-drm.ko.xz", "")]);
        let modinfo = |file: &Path| if file.ends_with("nvidia.ko.xz") { "620.73".into() } else { "wrong".to_owned() };
        assert_eq!(nvidia_version(folder.path(), &modinfo), Some("620.73".into()));
        assert_eq!(nvidia_version(&modules, &modinfo), None);
    }

    #[test]
    fn what_is_installed_and_what_waits() {
        let case = Pair::new();
        let (rev, profile) = (case.publish(), case.folder.path().join("profile"));
        write(&profile, &[("nixos-version", "27.05.20261201.c555305\n")]);
        let told = "since=100.5\nmessage=7 updates. Some local packages\n";
        let found = status_of(&case.mine, None, Some(rev.clone()), told, &profile);
        assert_eq!((found.installed.as_str(), found.installed_date.as_str()), ("27.05", "2026-12-01"));
        assert_eq!((found.rev, found.since, found.summary.as_str()), (Some(rev.clone()), 100.5, "7 updates."));
        let found = status_of(&case.mine, Some("other"), Some(rev), told, &profile);
        assert_eq!((found.rev.as_deref(), found.since, found.summary.as_str()), (Some("other"), 0.0, ""));
        // Nothing to compare with: what the checkout has is taken as installed.
        assert_eq!(status_of(&case.mine, Some(&case.head()), None, "", &profile).rev, None);
        assert_eq!(status_of(&case.mine, None, None, "", Path::new("/nowhere")).installed, "unknown");
    }
}
