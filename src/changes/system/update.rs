//! The full system update, to a commit of the configuration's branch on
//! GitHub: the newest one CI put in the cache (github.rs), or one that a
//! background job of the user's downloaded already.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use serde_json::Value;

use crate::changes::apps::update::other_changes;
use crate::changes::machine::Build;
use crate::changes::system::build_log::{BuildLog, package_name};
use crate::changes::system::prepare::{self, StepThrottle};
use crate::changes::system::{github, status};
use crate::changes::updater::Updater;
use crate::changes::{history, pins};
use crate::config::paths::SYSTEM_ATTR;
use crate::config::registry;
use crate::nix::binary_cache::{self, Archive, DryRun, Mirror};
use crate::structures::{
    DownloadEstimate, Event, HistoryEntry, HistoryKind, PackageDetails, PackageTask, Progress,
    Step, SystemPlan,
};
use crate::utils::{Error, Pins, Result, last_chars, process, resolve, thousands};

const PULL: &str = include_str!("../../../assets/pull.zsh");

type ConfirmDownload = Box<dyn Fn(DownloadEstimate) -> bool + Send + Sync>;

/// One system update.
pub struct SystemUpdate {
    pub updater: Arc<Updater>,
    /// The commit to install, None for the prefetched one.
    rev: Option<String>,
    /// Asked once the download size is known.
    agree: ConfirmDownload,
    throttle: StepThrottle,
}

impl SystemUpdate {
    /// `updater` is one for the `whole` system.
    pub fn new(updater: Arc<Updater>, rev: Option<String>, agree: ConfirmDownload) -> Self {
        Self {
            updater,
            rev,
            agree,
            throttle: StepThrottle::default(),
        }
    }

    fn report(&self, step: Step, fraction: f64, text: String) {
        self.throttle.report(&self.updater, step, fraction, text);
    }

    /// Bring `repo` to the commit, merging local edits (pull.zsh). Never
    /// interrupted halfway.
    fn pull(&self, repo: &Path, lock: Option<&Path>) -> Result<()> {
        let up = &self.updater;
        up.check()?;
        let mine = pins::read_pins(repo)?;
        let address = up.machine.address(&up.repo)?;
        let rev = self
            .rev
            .clone()
            .or_else(status::prefetched)
            .unwrap_or_default();
        let mut command = Command::new("zsh");
        command
            .args([
                "-f",
                "-c",
                PULL,
                "pull.zsh",
                &address,
                github::branch(),
                registry::shared_pins(),
            ])
            .arg(repo)
            .arg(lock.unwrap_or(Path::new("")))
            .arg(rev);
        let done = process::run(&mut command)
            .map_err(|error| Error::new(format!("zsh could not be started: {error}")))?;
        for line in done.out.lines().chain(done.err.lines()) {
            up.log(line.to_owned());
        }
        if !done.success() {
            let reason = done.err.trim();
            return Err(Error::with_details(
                "The update could not be combined with your configuration; nothing was changed",
                reason.strip_prefix("pull: ").unwrap_or(reason),
            ));
        }
        keep_app_pins(repo, &mine)
    }

    fn plan_fetch(&self, tree: &Path) -> Result<(DryRun, Option<String>)> {
        // Of a lock file that is no good, the evaluation says what is wrong.
        let wanted = prepare::parse_inputs(
            &serde_json::from_str(&status::read_trimmed(&tree.join("flake.lock")))
                .unwrap_or_default(),
        );
        let report = |step, fraction, text| self.report(step, fraction, text);
        prepare::fetch_sources(&self.updater, &wanted, &report)?;
        let found = prepare::evaluate(&self.updater, tree, &report)?;
        if !found.worked {
            return Err(Error::with_details(
                "The new versions do not work with your configuration; nothing was changed",
                last_chars(&found.text, 4000),
            ));
        }
        Ok((binary_cache::parse_dry_run(&found.text), found.derivation))
    }

    /// Download what the update needs. Returns the derivation of the system.
    pub fn fetch(&self, tree: &Path, ask: bool) -> Result<Option<String>> {
        let up = &self.updater;
        let (dry, derivation) = self.plan_fetch(tree)?;
        let mirror = Mirror::new(up.state.join("nix"));
        up.require_space(dry.download + dry.unpacked)?;
        // Asked first: looking up thousands of packages takes a while.
        if ask
            && !(self.agree)(DownloadEstimate {
                size: dry.download.saturating_sub(mirror.size()),
                builds: dry.builds,
            })
        {
            return Err(Error::Cancelled);
        }
        let looked = |done: usize, total: usize| {
            let text = format!(
                "{} of {} packages",
                thousands(done as u64),
                thousands(total as u64)
            );
            self.report(Step::Lookup, done as f64 / total.max(1) as f64, text);
        };
        let mut archives = if dry.paths.is_empty() {
            Vec::new()
        } else {
            binary_cache::find_archives(&dry.paths, &up.control, &looked)?
        };
        // Largest first keeps the lanes busy to the end.
        archives.sort_by_key(|archive| std::cmp::Reverse(archive.download.size));
        let piece = |path: &str, size, build, details| PackageTask {
            path: path.into(),
            name: package_name(path).into(),
            size,
            build,
            details,
        };
        let downloads = archives.iter().map(|archive| {
            piece(
                &archive.path,
                archive.download.size.unwrap_or(0),
                false,
                archive.details(),
            )
        });
        up.emit(Event::Board(
            downloads
                .chain(
                    dry.derivations
                        .iter()
                        .map(|path| piece(path, 0, true, PackageDetails::default())),
                )
                .collect(),
        ));
        if !archives.is_empty() {
            let report = |progress: Progress| up.emit(Event::Downloading(None, progress));
            let bad = mirror.fetch(&archives, &up.control, &report, &|paths, fraction| {
                up.emit(Event::Pieces(paths.to_vec(), fraction))
            });
            let bad = bad.map_err(|error| match error {
                Error::Cancelled => Error::Cancelled,
                error => Error::new(format!("The download failed: {error}")),
            })?;
            up.emit(Event::Importing);
            // Nix gets the bad ones itself, once what they need is there.
            let late = binary_cache::find_dependents(&archives, &bad);
            let (apart, fine): (Vec<&Archive>, Vec<&Archive>) = archives
                .iter()
                .partition(|archive| late.contains(&archive.path) || bad.contains(&archive.path));
            self.import(&mirror, &fine)?;
            if !bad.is_empty() {
                up.run(
                    Command::new("nix-store").arg("--realise").args(&bad),
                    None,
                    "",
                )?;
                self.import(
                    &mirror,
                    &apart
                        .into_iter()
                        .filter(|archive| late.contains(&archive.path))
                        .collect::<Vec<_>>(),
                )?;
            }
        }
        mirror.clear();
        Ok(derivation)
    }

    fn import(&self, mirror: &Mirror, archives: &[&Archive]) -> Result<()> {
        if archives.is_empty() {
            return Ok(());
        }
        let paths: String = archives
            .iter()
            .map(|archive| archive.path.clone() + "\n")
            .collect();
        if self
            .updater
            .run(&mut mirror.command(archives)?, None, &paths)?
            != 0
        {
            // `nix build` fetches whatever is still missing.
            self.updater
                .log("The downloaded files could not be imported.".into());
        }
        Ok(())
    }

    /// Build until it is done, over pauses and changed limits.
    fn build(&self, tree: &Path, link: &Path, attributes: &[String]) -> Result<(bool, String)> {
        let up = &self.updater;
        loop {
            {
                let mut now = up.now();
                (now.building, now.interrupted, now.cores_wait) = (true, false, false);
                now.at_work.clear();
            }
            if !up.control.paused() {
                let mut progress = BuildLog::new(up);
                let build = Build {
                    attributes: attributes.to_vec(),
                    options: vec!["--log-format", "internal-json", "-v"],
                    on_line: Some(&mut |line| progress.line(line)),
                };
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
    pub fn run(&self, confirm: &dyn Fn(&SystemPlan) -> bool) -> Result<SystemPlan> {
        let up = &self.updater;
        let profile = up.machine.profile();
        let _turn = up.take_turn()?;
        let work = tempfile::Builder::new()
            .prefix("system-update-")
            .tempdir()?;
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
            let (worked, log) = self.build(&tree, &link, &build_target(derivation.as_deref()))?;
            if !worked {
                return Err(Error::with_details(
                    "The update did not build; nothing was changed",
                    last_chars(&log, 8000),
                ));
            }
            // Edits made meanwhile belong in the new system too.
            if up.fingerprint()? == seen {
                break seen;
            }
        };

        let (system, current) = (resolve(&link), resolve(&profile));
        let diff = up.machine.diff(&system);
        let plan = SystemPlan {
            changes: other_changes(&diff, &[]),
            next_boot: up.machine.must_wait(&system),
            restart: status::has_new_kernel(&system),
            diff,
        };
        let mut clean = true;
        if system == current {
            up.begin_installing()?;
        } else {
            if !confirm(&plan) {
                return Err(Error::Cancelled);
            }
            // Nothing below may see a checkout other than the one built.
            if up.fingerprint()? != seen {
                return Err(Error::new(
                    "Your configuration changed while the question was open; nothing was installed. Start again",
                ));
            }
            clean = up.machine.install(up, &system, plan.next_boot)?;
            let mut event = HistoryEntry::new(HistoryKind::System, Vec::new());
            (event.before, event.after) = (
                current.to_string_lossy().into(),
                system.to_string_lossy().into(),
            );
            history::insert(&up.state, event);
        }
        self.pull(&up.repo, Some(&tree.join("flake.lock")))
            .map_err(|error| match error {
                Error::Cancelled => error,
                _ => Error::with_details(
                    "Installed, but your configuration folder could not follow. \
                 A rebuild would go back to the old versions until it does",
                    if error.details().is_empty() {
                        error.to_string()
                    } else {
                        error.details().to_owned()
                    },
                ),
            })?;
        if !clean {
            return Err(Error::unclean("Updated", &up.now().log));
        }
        Ok(plan)
    }
}

/// Apps that have their own Update button stay at their version. One whose pin
/// has new fields goes along: its package needs those.
fn keep_app_pins(repo: &Path, mine: &Pins) -> Result<()> {
    let fields = |pin: &Value| {
        let mut names: Vec<String> = pin
            .as_object()
            .into_iter()
            .flat_map(|pin| pin.keys().cloned())
            .collect();
        names.sort();
        names
    };
    registry::register(repo);
    let now = pins::read_pins(repo)?;
    let kept = registry::apps()
        .into_iter()
        .filter(|app| !app.hidden)
        .filter_map(|app| {
            let (old, new) = (mine.get(&app.id)?, now.get(&app.id)?);
            (old != new && fields(old) == fields(new)).then(|| (app, Some(old.clone())))
        });
    pins::write_pins(repo, &kept.collect())
}

/// What to build: the evaluated system, so that the configuration is not read a
/// second time, unless a cleanup removed it meanwhile.
fn build_target(derivation: Option<&str>) -> Vec<String> {
    match derivation {
        Some(derivation) if Path::new(derivation).exists() => vec![format!("{derivation}^out")],
        _ => vec![SYSTEM_ATTR.clone()],
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::changes::changer::tests::{ALONE, commit};
    use crate::changes::machine::Machine;
    use crate::changes::updater::CoresChange;
    use crate::utils::process::Output;
    use crate::utils::{Control, json as js, lock};

    /// A checkout with edits of its own, and the branch on GitHub it follows.
    pub struct Pair {
        pub folder: tempfile::TempDir,
        theirs: PathBuf,
        pub mine: PathBuf,
        _alone: std::sync::MutexGuard<'static, ()>,
    }

    fn pins(versions: &[(&str, &str)]) -> String {
        json!(
            versions
                .iter()
                .map(|(name, version)| ((*name).to_owned(), json!({"version": version})))
                .collect::<serde_json::Map<_, _>>()
        )
        .to_string()
            + "\n"
    }

    fn told(folder: &Path, words: &[&str]) -> String {
        let done = process::git(
            folder,
            &[&["-c", "user.name=t", "-c", "user.email=t"], words].concat(),
        )
        .unwrap();
        assert!(done.success(), "{words:?}: {}", done.err);
        done.out.trim().into()
    }

    pub fn write(root: &Path, files: &[(&str, &str)]) {
        for (name, text) in files {
            fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            fs::write(root.join(name), text).unwrap();
        }
    }

    impl Pair {
        pub fn new() -> Self {
            let alone = lock(&ALONE);
            let folder = tempfile::tempdir().unwrap();
            let (theirs, mine) = (folder.path().join("theirs"), folder.path().join("mine"));
            let lock = "{\"nodes\": {\"root\": {\"inputs\": {}}}}\n";
            write(
                &theirs,
                &[
                    ("a.nix", "1\n2\n3\n4\n5\n6\n7\n"),
                    ("flake.lock", lock),
                    (
                        registry::shared_pins(),
                        &pins(&[("x", "1"), ("y", "1"), ("z", "1")]),
                    ),
                ],
            );
            commit(&theirs);
            told(
                folder.path(),
                &[
                    "clone",
                    "-q",
                    &theirs.to_string_lossy(),
                    &mine.to_string_lossy(),
                ],
            );
            Self {
                folder,
                theirs,
                mine,
                _alone: alone,
            }
        }

        pub fn publish(&self) -> String {
            write(
                &self.theirs,
                &[
                    ("a.nix", "1\n2\n3\n4\n5\n6\nseven\n"),
                    (
                        registry::shared_pins(),
                        &pins(&[("x", "2"), ("y", "3"), ("z", "1")]),
                    ),
                ],
            );
            told(&self.theirs, &["add", "."]);
            told(&self.theirs, &["commit", "-qm", "two"]);
            told(&self.theirs, &["rev-parse", "HEAD"])
        }

        fn pull(&self, rev: &str, branch: &str, versions: &str) -> Output {
            process::run(
                Command::new("zsh")
                    .args(["-f", "-c", PULL, "pull.zsh"])
                    .arg(&self.theirs)
                    .args([branch, versions])
                    .arg(&self.mine)
                    .args(["", rev]),
            )
            .unwrap()
        }

        pub fn head(&self) -> String {
            told(&self.mine, &["rev-parse", "HEAD"])
        }

        fn text(&self) -> String {
            fs::read_to_string(self.mine.join("a.nix")).unwrap()
        }

        fn versions(&self, file: &str) -> Vec<(String, String)> {
            let found: Value =
                serde_json::from_str(&fs::read_to_string(self.mine.join(file)).unwrap()).unwrap();
            found
                .as_object()
                .unwrap()
                .iter()
                .map(|(name, pin)| (name.clone(), js::text(pin, "version").to_owned()))
                .collect()
        }
    }

    fn owned(versions: &[(&str, &str)]) -> Vec<(String, String)> {
        versions
            .iter()
            .map(|(name, version)| ((*name).into(), (*version).into()))
            .collect()
    }

    #[test]
    fn edits_are_merged() {
        let case = Pair::new();
        let rev = case.publish();
        write(
            &case.mine,
            &[
                ("a.nix", "one\n2\n3\n4\n5\n6\n7\n"),
                (
                    registry::shared_pins(),
                    &pins(&[("x", "1.5"), ("y", "4"), ("z", "2")]),
                ),
            ],
        );
        let done = case.pull(&rev, "main", registry::shared_pins());
        assert_eq!((done.code, done.err.as_str()), (0, ""));
        assert_eq!(
            (case.head(), case.text()),
            (rev.clone(), "one\n2\n3\n4\n5\n6\nseven\n".into())
        );
        assert_eq!(
            case.versions(registry::shared_pins()),
            owned(&[("x", "2"), ("y", "4"), ("z", "2")])
        );
        assert!(case.pull(&rev, "main", registry::shared_pins()).success()); // already there
    }

    #[test]
    fn a_versions_file_that_is_not_on_github_yet() {
        let case = Pair::new();
        let rev = case.publish();
        for staged in [false, true] {
            told(
                &case.mine,
                &[
                    "reset",
                    "-q",
                    "--hard",
                    if staged { "HEAD~1" } else { "HEAD" },
                ],
            );
            write(&case.mine, &[("mine.json", &pins(&[("x", "1")]))]);
            if staged {
                told(&case.mine, &["add", "mine.json"]);
            }
            let done = case.pull(&rev, "main", "mine.json");
            assert!(done.success(), "{}", done.err);
            assert_eq!(
                (case.head(), case.versions("mine.json")),
                (rev.clone(), owned(&[("x", "1")]))
            );
        }
    }

    #[test]
    fn a_conflict_changes_nothing() {
        let case = Pair::new();
        let (rev, before) = (case.publish(), case.head());
        write(&case.mine, &[("a.nix", "1\n2\n3\n4\n5\n6\nmine\n")]);
        let done = case.pull(&rev, "main", registry::shared_pins());
        assert_eq!(
            (done.code, case.head(), case.text()),
            (1, before, "1\n2\n3\n4\n5\n6\nmine\n".into())
        );
        assert!(done.err.contains("a.nix"));
    }

    #[test]
    fn refusals() {
        let case = Pair::new();
        let rev = case.publish();
        assert!(
            case.pull("main", "main", registry::shared_pins())
                .err
                .contains("not a commit")
        );
        assert!(
            case.pull(&rev, "trunk", registry::shared_pins())
                .err
                .contains("not trunk")
        );
        told(&case.mine, &["commit", "-q", "--allow-empty", "-m", "mine"]);
        assert!(
            case.pull(&rev, "main", registry::shared_pins())
                .err
                .contains("not on GitHub")
        );
    }

    type Step = Box<dyn FnMut(&Updater, &mut dyn FnMut(&str) -> bool) -> (bool, String) + Send>;

    /// A computer on which `builds` says how each build goes.
    struct Fake {
        pub(super) folder: PathBuf,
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

        fn address(&self, _: &Path) -> Result<String> {
            Ok(self.address.to_string_lossy().into())
        }

        fn fetch_system(&self, _: &SystemUpdate, tree: &Path, _: bool) -> Result<Option<String>> {
            lock(&self.order).push(told(tree, &["rev-parse", "HEAD"]));
            Ok(None)
        }

        fn build(
            &self,
            updater: &Updater,
            _: &Path,
            link: &Path,
            build: Build,
        ) -> Result<(bool, String)> {
            assert_eq!(build.attributes, std::slice::from_ref(&*SYSTEM_ATTR));
            let answer = lock(&self.builds)(updater, build.on_line.unwrap());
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

        fn install(&self, updater: &Updater, _: &Path, _: bool) -> Result<bool> {
            updater.begin_installing()?;
            lock(&self.order).push(format!(
                "install at {}",
                told(&updater.repo, &["rev-parse", "HEAD"])
            ));
            self.installs.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        }
    }

    pub struct Run {
        pub upgrade: SystemUpdate,
        machine: Arc<Fake>,
        pub events: Arc<Mutex<Vec<Event>>>,
    }

    pub fn prepared(case: &Pair, rev: &str, builds: Step) -> Run {
        let folder = case.folder.path().to_owned();
        fs::create_dir_all(folder.join("new")).unwrap();
        let machine = Arc::new(Fake {
            folder: folder.clone(),
            address: case.theirs.clone(),
            builds: Mutex::new(builds),
            installs: AtomicUsize::new(0),
            order: Mutex::default(),
        });
        let events: Arc<Mutex<Vec<Event>>> = Arc::default();
        let seen = events.clone();
        let updater = Updater::new(
            case.mine.clone(),
            folder.join("state"),
            Control::default(),
            machine.clone(),
            Arc::new(move |event| lock(&seen).push(event)),
        );
        Run {
            upgrade: SystemUpdate::new(
                Arc::new(updater.turns_in(&folder).whole()),
                Some(rev.into()),
                Box::new(|_| true),
            ),
            machine,
            events,
        }
    }

    #[test]
    fn the_checkout_follows_only_after_installing() {
        let case = Pair::new();
        let (rev, before) = (case.publish(), case.head());
        let run = prepared(&case, &rev, Box::new(|_, _| (true, String::new())));
        assert_eq!(run.upgrade.run(&|_| false).unwrap_err(), Error::Cancelled);
        assert_eq!(
            (case.head(), run.machine.installs.load(Ordering::SeqCst)),
            (before.clone(), 0)
        );
        run.upgrade.run(&|_| true).unwrap();
        assert_eq!(
            *lock(&run.machine.order),
            [rev.clone(), rev.clone(), format!("install at {before}")]
        );
        assert_eq!(
            (
                case.head(),
                history::fetch(&run.upgrade.updater.state)[0].kind
            ),
            (rev, HistoryKind::System)
        );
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
        assert_eq!(lock(&run.machine.order).len(), 3);
        assert_eq!(case.text(), "one\n2\n3\n4\n5\n6\nseven\n");
    }

    #[test]
    fn apps_with_their_own_update_stay() {
        // Hidden ones, and those whose package needs a new pin, go along.
        let case = Pair::new();
        let old = json!({"claude": {"version": "1", "sha256": "a"}, "codex": {"version": "1", "hash": "a"}, "chatgpt": {"version": "1", "hash": "a"}});
        let new = json!({"claude": {"version": "2", "sha256": "b"}, "codex": {"version": "2", "hash": "b", "more": "c"}, "chatgpt": {"version": "2", "hash": "b"}, "new": {"version": "1"}});
        write(&case.mine, &[(registry::shared_pins(), &new.to_string())]);
        keep_app_pins(&case.mine, old.as_object().unwrap()).unwrap();
        assert_eq!(
            case.versions(registry::shared_pins()),
            owned(&[
                ("claude", "1"),
                ("codex", "2"),
                ("chatgpt", "2"),
                ("new", "1")
            ])
        );
    }

    fn build(run: &Run) -> Result<(bool, String)> {
        run.upgrade.build(
            Path::new("/"),
            &run.machine.folder.join("system"),
            std::slice::from_ref(&*SYSTEM_ATTR),
        )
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
                    let (mut child, process) =
                        updater.start(Command::new("sleep").arg("20")).unwrap();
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
        assert_eq!(*lock(&run.events), [Event::Paused, Event::Building(None)]);
    }

    #[test]
    fn a_new_core_limit_during_the_build() {
        // The build starts again with it, but a long package is finished first.
        let case = Pair::new();
        let (limits, mut runs) = (Arc::new(Mutex::new(Vec::new())), 0);
        let (seen, drv) = (
            limits.clone(),
            format!("/nix/store/{}-linux-7.4.drv", "a".repeat(32)),
        );
        let step: Step = Box::new(move |updater, line| {
            runs += 1;
            let control = &updater.control;
            lock(&seen).push(control.cores());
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
                assert_eq!(updater.apply_cores(false), Some(CoresChange::Restarted));
                return ended(false);
            }
            tell(json!({"action": "start", "id": 1, "type": 104}));
            tell(json!({"action": "start", "id": 2, "type": 105, "fields": [drv]}));
            updater.now().at_work[0].1 -= Duration::from_secs(600);
            if runs == 2 {
                control.set_cores(8);
                assert!(
                    matches!(updater.apply_cores(false), Some(CoresChange::After(name, time)) if name == "linux-7.4" && time.as_secs() == 600)
                );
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
        assert_eq!(*lock(&limits), [0, 4, 8]);
        assert!(!lock(&run.events).contains(&Event::Paused));
    }

    #[test]
    fn the_evaluated_system_is_built() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("x.drv");
        let name = file.to_string_lossy().into_owned();
        assert_eq!(
            [build_target(None), build_target(Some(&name))],
            [[SYSTEM_ATTR.clone()], [SYSTEM_ATTR.clone()]]
        );
        fs::write(&file, "").unwrap();
        assert_eq!(build_target(Some(&name)), [format!("{name}^out")]);
    }
}
