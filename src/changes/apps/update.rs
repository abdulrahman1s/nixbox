//! Update single apps: download them side by side, build with all that work,
//! ask, and install.

use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use crate::changes::updater::{Updater, UpdaterState};
use crate::changes::{history, pins};
use crate::nix::download::{fetch_to_store, partial_size};
use crate::structures::{
    App, Event, HistoryEntry, HistoryKind, Job, JobState, Progress, Release, Transfer, UpdatePlan,
    pair,
};
use crate::utils::{
    Control, Error, Pins, Result, captures, find_all, group, http, is_match, is_newer, last_chars,
    regex, resolve, wait_while,
};

const PARALLEL: usize = 3;

type AppPin = (Arc<App>, Value);

impl UpdaterState {
    pub(super) fn job(&self, app: &App) -> Option<&Job> {
        self.jobs
            .iter()
            .find(|(other, _)| other.as_ref() == app)
            .map(|(_, job)| job)
    }

    pub(super) fn job_mut(&mut self, app: &App) -> Option<&mut Job> {
        self.jobs
            .iter_mut()
            .find(|(other, _)| other.as_ref() == app)
            .map(|(_, job)| job)
    }

    pub(super) fn ready(&self) -> Vec<(Arc<App>, Value)> {
        let ready = self
            .jobs
            .iter()
            .filter(|(_, job)| job.state == JobState::Ready);
        ready
            .filter_map(|(app, job)| Some((app.clone(), job.release.as_ref()?.pin.clone())))
            .collect()
    }

    pub(super) fn errors(&self) -> Vec<String> {
        self.jobs
            .iter()
            .map(|(_, job)| job.error.clone())
            .filter(|error| !error.is_empty())
            .collect()
    }
}

/// The apps whose own derivation failed, by name.
pub(crate) fn find_broken(apps: &[Arc<App>], log: &str) -> Vec<Arc<App>> {
    let told: String = log
        .lines()
        .filter(|line| is_match(regex!("error:|Cannot build|build of|builder for"), line))
        .map(|line| format!("{line}\n"))
        .collect();
    let names: Vec<&str> = find_all(regex!(r"/nix/store/[a-z0-9]{32}-([^'\s]+)\.drv"), &told)
        .map(|found| group(&found, 1))
        .collect();
    let own = |app: &App, name: &str| {
        name.strip_prefix(app.pname())
            .is_some_and(|rest| is_match(regex!(r"\A(-\d|-sandboxed|\z)"), rest))
    };
    apps.iter()
        .filter(|app| names.iter().any(|name| own(app, name)))
        .cloned()
        .collect()
}

/// The changes `nvd diff` lists, except those of these apps.
pub fn other_changes(diff: &str, apps: &[Arc<App>]) -> Vec<String> {
    let change = |line: &str| {
        let found = captures(regex!(r"\A\[([UDCAR])[^\]]*\]\s+#\d+\s+(\S+)\s+(.*)"), line)?;
        let (name, versions) = (group(&found, 2), group(&found, 3));
        // Also a different number of generated files.
        if name.starts_with("unit-")
            || is_match(
                regex!(r"\A<none>( x\d+)? -> <none>( x\d+)?\z"),
                versions.trim(),
            )
        {
            return None;
        }
        if apps.iter().any(|app| {
            name.strip_prefix(app.pname())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
        }) {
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

impl Updater {
    /// Let one more app join. False once the downloads are over.
    pub fn add(self: &Arc<Self>, app: &Arc<App>) -> bool {
        let control = {
            let mut now = self.now();
            if !now.open
                || now
                    .job(app)
                    .is_some_and(|job| matches!(job.state, JobState::Active | JobState::Ready))
            {
                return false;
            }
            let job = Job {
                control: self.control.child(),
                state: JobState::Active,
                release: None,
                error: String::new(),
            };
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
            let Some(job) = now.job(app).filter(|job| going(job)).cloned() else {
                return true;
            };
            if !now.open
                && !now
                    .jobs
                    .iter()
                    .any(|(other, job)| other != app && going(job))
            {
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
        let work = || -> Result<Release> {
            control.enter(|| self.emit(Event::Waiting(app.clone())))?;
            self.emit(Event::Checking(app.clone()));
            let release = self.release(app)?;
            control.check()?;
            let result = self.machine.download(self, app, &release, control);
            result.map_err(|error| match error {
                Error::Cancelled => Error::Cancelled,
                error => Error::new(format!("{} could not be downloaded: {error}", app.name)),
            })?;
            Ok(release)
        };
        // A waiting update must always hear the end.
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| {
                Err(Error::new(format!(
                    "{}: the program made a mistake",
                    app.name
                )))
            });
        control.leave();
        let mut now = self.now();
        let (state, event) = match result {
            _ if control.stopped() => (JobState::Cancelled, Event::Cancelled(app.clone())),
            Err(Error::Cancelled) => (JobState::Cancelled, Event::Cancelled(app.clone())),
            Ok(release) => {
                if let Some(job) = now.job_mut(app) {
                    job.release = Some(release);
                }
                (JobState::Ready, Event::Downloaded(app.clone()))
            }
            Err(error) => {
                let message = error.to_string();
                if let Some(job) = now.job_mut(app) {
                    job.error.clone_from(&message);
                }
                (JobState::Failed, Event::Failed(app.clone(), message))
            }
        };
        if let Some(job) = now.job_mut(app) {
            job.state = state;
        }
        self.emit(event);
        self.changed.notify_all();
    }

    /// Bring the files of a release into the store.
    pub fn download(&self, app: &Arc<App>, release: &Release, control: &Control) -> Result<()> {
        let folder = self.state.join("downloads");
        let mut files = release.downloads.clone();
        for file in &mut files {
            file.size = file.size.or_else(|| http::remote_size(&file.url));
        }
        let total =
            Some(files.iter().filter_map(|file| file.size).sum()).filter(|total| *total > 0);
        let mut finished = 0;
        for file in &files {
            let mut report = |progress: Progress| {
                self.emit(Event::Downloading(
                    Some(app.clone()),
                    Progress {
                        done: finished + progress.done,
                        total,
                        ..progress
                    },
                ))
            };
            report(Progress {
                state: Transfer::Downloading,
                done: partial_size(file, &app.id, &folder),
                total,
                speed: 0.0,
                wait: 0,
            });
            fetch_to_store(file, &app.id, &folder, control, &mut report)?;
            finished += file.size.unwrap_or(0);
        }
        Ok(())
    }

    fn release(&self, app: &App) -> Result<Release> {
        let named = |error: Error| Error::new(format!("{}: {error}", app.name));
        let pins = pins::read_pins(&self.repo)?;
        let pin = pins.get(&app.id).ok_or_else(|| {
            Error::new(format!("{} has no version in your configuration", app.name))
        })?;
        let latest = self.machine.latest(app).map_err(named)?;
        if is_newer(&latest, pins::pinned_version(pin)) {
            return self.machine.resolve(app, &latest).map_err(named);
        }
        let installed = pins::installed_versions(&self.repo, &self.machine.profile())?;
        if installed
            .get(&app.id)
            .is_some_and(|installed| is_newer(pins::pinned_version(pin), installed))
        {
            return Ok(Release {
                pin: pin.clone(),
                downloads: Vec::new(),
            }); // pinned but not installed yet
        }
        Err(Error::new(format!("{} is already up to date", app.name)))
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
    fn finish_downloads(&self) {
        let going = |now: &mut UpdaterState| {
            now.jobs
                .iter()
                .any(|(_, job)| job.state == JobState::Active)
        };
        wait_while(&self.changed, self.now(), going).open = false;
    }

    fn collect(&self) -> Result<()> {
        self.finish_downloads();
        self.check()?;
        let now = self.now();
        match (now.ready().is_empty(), now.errors()) {
            (false, _) => Ok(()),
            (true, errors) if errors.is_empty() => Err(Error::Cancelled),
            (true, errors) => Err(Error::new(errors.join("\n"))),
        }
    }

    /// Build with every app that is ready and builds; their pins, and the apps
    /// that did not.
    fn build_apps(
        &self,
        tree: &Path,
        link: &Path,
        before: &Pins,
    ) -> Result<(Vec<AppPin>, Vec<Arc<App>>)> {
        let mut broken_ones: Vec<Arc<App>> = Vec::new();
        loop {
            let (pins, jobs) = {
                let mut now = self.now();
                (now.building, now.interrupted) = (true, false);
                let mut pins = now.ready();
                pins.retain(|(app, _)| !broken_ones.contains(app));
                (
                    pins,
                    now.jobs
                        .iter()
                        .map(|(app, _)| app.clone())
                        .collect::<Vec<_>>(),
                )
            };
            if pins.is_empty() {
                return Err(Error::Cancelled);
            }
            let pin_of = |app: &Arc<App>| {
                pins.iter()
                    .find(|(other, _)| other == app)
                    .map(|(_, pin)| pin)
                    .or_else(|| before.get(&app.id))
                    .cloned()
            };
            pins::write_pins(
                tree,
                &jobs
                    .into_iter()
                    .map(|app| (app.clone(), pin_of(&app)))
                    .collect(),
            )?;
            let (worked, log) = self.build_system(tree, link)?;
            {
                let mut now = self.now();
                // One was cancelled meanwhile, or the build has to start again.
                if pins
                    .iter()
                    .any(|(app, _)| now.job(app).is_none_or(|job| job.state != JobState::Ready))
                    || now.interrupted && !worked
                {
                    continue;
                }
                now.building = false;
            }
            if worked {
                return Ok((pins, broken_ones));
            }
            let apps: Vec<Arc<App>> = pins.iter().map(|(app, _)| app.clone()).collect();
            let broken = find_broken(&apps, &log);
            if !broken_ones.is_empty() && broken.is_empty() {
                return Err(Error::with_details(
                    "The system did not build; nothing was changed",
                    last_chars(&log, 8000),
                ));
            }
            if broken.is_empty() || broken.len() == apps.len() {
                let names: Vec<&str> = if broken.is_empty() { &apps } else { &broken }
                    .iter()
                    .map(|app| app.name.as_str())
                    .collect();
                return Err(Error::with_details(
                    format!("{} did not build; nothing was changed", names.join(", ")),
                    last_chars(&log, 8000),
                ));
            }
            broken_ones.extend(broken);
        }
    }

    /// Update the apps. Returns the installed Plan.
    pub fn update(
        self: &Arc<Self>,
        apps: &[Arc<App>],
        confirm: &dyn Fn(&UpdatePlan) -> bool,
    ) -> Result<UpdatePlan> {
        let _turn = self.take_turn()?;
        let work = tempfile::Builder::new().prefix("nixbox-").tempdir()?;
        let result = self.update_in(work.path(), apps, confirm);
        for child in self.control.children() {
            child.stop();
        }
        self.finish_downloads();
        result
    }

    fn update_in(
        self: &Arc<Self>,
        work: &Path,
        apps: &[Arc<App>],
        confirm: &dyn Fn(&UpdatePlan) -> bool,
    ) -> Result<UpdatePlan> {
        self.require_space(0)?;
        let profile = self.machine.profile();
        let (before, installed) = (
            pins::read_pins(&self.repo)?,
            pins::installed_versions(&self.repo, &profile)?,
        );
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
            let baseline = baseline
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            collected?;
            Ok::<_, Error>(Path::new(&baseline?) != resolve(&profile))
        })?;

        self.emit(Event::Building(None));
        let link = work.join("system");
        let (pins, broken) = self.build_apps(&tree, &link, &before)?;

        let system = resolve(&link);
        let next_boot = self
            .machine
            .next_boot(&system, pins.iter().any(|(app, _)| app.kernel_module))?;
        let diff = self.machine.diff(&system);
        let updated: Vec<Arc<App>> = pins.iter().map(|(app, _)| app.clone()).collect();
        let old = |app: &App| installed.get(&app.id).cloned().unwrap_or_default();
        let plan = UpdatePlan {
            updates: pins
                .iter()
                .map(|(app, pin)| (app.clone(), old(app), pins::pinned_version(pin).to_owned()))
                .collect(),
            failed: broken,
            other_changes: other_changes(&diff, &updated),
            pending_edits: pending,
            next_boot,
            diff,
            skipped: self.now().errors(),
        };
        if !confirm(&plan) {
            return Err(Error::Cancelled);
        }
        let current = resolve(&profile);
        let clean = self.machine.install(self, &system, next_boot)?;
        pins::write_pins(
            &self.repo,
            &pins
                .iter()
                .map(|(app, pin)| (app.clone(), Some(pin.clone())))
                .collect(),
        )?;
        let mut event = HistoryEntry::new(
            HistoryKind::Update,
            plan.updates
                .iter()
                .map(|(app, old, new)| (app.name.clone(), old.clone(), new.clone()))
                .collect(),
        );
        (event.before, event.after) = (
            current.to_string_lossy().into(),
            system.to_string_lossy().into(),
        );
        let moved = pins
            .iter()
            .filter_map(|(app, pin)| Some((app, before.get(&app.id)?, pin)))
            .filter(|(_, old, new)| old != new);
        event.pins = moved
            .map(|(app, old, new)| (app.id.clone(), pair(old.clone(), new.clone())))
            .collect();
        history::insert(&self.state, event);
        if !clean {
            return Err(Error::unclean("Updated", &self.now().log));
        }
        Ok(plan)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use serde_json::json;

    use super::*;
    use crate::changes::changer::tests::commit;
    use crate::changes::machine::{Build, Machine};
    use crate::config::registry;
    use crate::utils::{json as js, lock};

    type Step = Box<dyn FnMut(&Updater, &Path) -> Result<(bool, String)> + Send>;

    /// Builds what the test says; every new version is 9.
    struct Fake {
        profile: PathBuf,
        builds: Mutex<Step>,
        /// Downloads end only when their app is in here.
        gates: Option<Mutex<Vec<String>>>,
        running: Mutex<Vec<String>>,
        most: Mutex<usize>,
        /// What the servers do not answer for.
        broken: Mutex<Vec<String>>,
    }

    impl Machine for Fake {
        fn profile(&self) -> PathBuf {
            self.profile.clone()
        }

        fn short_of_space(&self, _: (u64, u64)) -> bool {
            false
        }

        fn latest(&self, app: &App) -> Result<String> {
            if lock(&self.broken).contains(&app.id) {
                return Err(Error::new("no answer"));
            }
            Ok("9".into())
        }

        fn resolve(&self, _: &App, version: &str) -> Result<Release> {
            Ok(Release {
                pin: json!({"version": version, "hash": "new"}),
                downloads: Vec::new(),
            })
        }

        fn download(
            &self,
            _: &Updater,
            app: &Arc<App>,
            _: &Release,
            control: &Control,
        ) -> Result<()> {
            let Some(gates) = &self.gates else {
                return Ok(());
            };
            let enter = || {
                let mut running = lock(&self.running);
                running.push(app.id.clone());
                let mut most = lock(&self.most);
                *most = running.len().max(*most);
            };
            let leave = || lock(&self.running).retain(|other| *other != app.id);
            enter();
            while !lock(gates).contains(&app.id) {
                std::thread::sleep(Duration::from_millis(5));
                if control.paused() {
                    leave();
                    control.leave();
                    control.wait_while_paused();
                    control.enter(|| ())?;
                    enter();
                }
                if control.stopped() {
                    break;
                }
            }
            leave();
            control.check()
        }

        fn evaluate(&self, _: &Updater, _: &Path) -> Result<String> {
            Ok("/system".into())
        }

        fn build(
            &self,
            updater: &Updater,
            tree: &Path,
            link: &Path,
            _: Build,
        ) -> Result<(bool, String)> {
            let (worked, log) = lock(&self.builds)(updater, tree)?;
            if worked {
                std::os::unix::fs::symlink("/nix/store", link)?;
            }
            Ok((worked, log))
        }

        fn diff(&self, _: &Path) -> String {
            String::new()
        }

        fn next_boot(&self, _: &Path, _: bool) -> Result<bool> {
            Ok(false)
        }

        fn install(&self, _: &Updater, _: &Path, _: bool) -> Result<bool> {
            Ok(true)
        }
    }

    struct Case {
        folder: tempfile::TempDir,
        repo: PathBuf,
        machine: Arc<Fake>,
        updater: Arc<Updater>,
    }

    /// The versions of a file, by app.
    fn versions(tree: &Path, file: &str) -> BTreeMap<String, String> {
        let text = std::fs::read_to_string(tree.join(file)).unwrap();
        let pins: Pins = serde_json::from_str(&text).unwrap();
        pins.iter()
            .map(|(app, pin)| (app.clone(), js::text(pin, "version").to_owned()))
            .collect()
    }

    fn owned(pins: &[(&str, &str)]) -> BTreeMap<String, String> {
        pins.iter()
            .map(|(app, version)| ((*app).to_owned(), (*version).to_owned()))
            .collect()
    }

    impl Case {
        fn new(gated: bool, builds: Step) -> Self {
            let folder = tempfile::tempdir().unwrap();
            let repo = folder.path().join("repo");
            let local: serde_json::Map<_, _> = ["a", "b", "c", "d", "e", "happier"]
                .map(|id| (id.to_owned(), json!({"version": "1", "hash": "x"})))
                .into_iter()
                .collect();
            for (file, content) in [
                (
                    registry::shared_pins(),
                    json!({"codex": {"version": "1", "hash": "a"}, "claude": {"version": "2", "sha256": "b"}}),
                ),
                (registry::local_pins(), Value::Object(local)),
            ] {
                std::fs::create_dir_all(repo.join(file).parent().unwrap()).unwrap();
                std::fs::write(repo.join(file), content.to_string()).unwrap();
            }
            commit(&repo);
            let (profile, runtime) = (folder.path().join("profile"), folder.path().join("run"));
            std::fs::create_dir(&profile).unwrap();
            std::fs::create_dir(&runtime).unwrap();
            let machine = Arc::new(Fake {
                profile,
                builds: Mutex::new(builds),
                gates: gated.then(Mutex::default),
                running: Mutex::default(),
                most: Mutex::default(),
                broken: Mutex::default(),
            });
            let updater = Updater::new(
                repo.clone(),
                folder.path().join("state"),
                Control::default(),
                machine.clone(),
                Arc::new(|_| ()),
            );
            Self {
                updater: Arc::new(updater.turns_in(&runtime)),
                folder,
                repo,
                machine,
            }
        }

        fn update(&self, apps: &[Arc<App>]) -> Result<UpdatePlan> {
            self.updater.update(apps, &|_| true)
        }

        fn open(&self, ids: &[&str]) {
            let gates = self.machine.gates.as_ref().unwrap();
            lock(gates).extend(ids.iter().map(|&id| id.to_owned()));
        }

        fn running(&self) -> Vec<String> {
            let mut running = lock(&self.machine.running).clone();
            running.sort();
            running
        }

        /// Run an update on a thread, and the rest of the test meanwhile.
        fn during(&self, apps: &[Arc<App>], test: impl FnOnce()) -> Result<UpdatePlan> {
            std::thread::scope(|scope| {
                let update = scope.spawn(|| self.update(apps));
                test();
                update.join().unwrap()
            })
        }

        fn is_free(&self) -> bool {
            let mut left = std::fs::read_dir(self.folder.path().join("run")).unwrap();
            left.next().is_none()
        }
    }

    fn known(id: &str) -> Arc<App> {
        registry::find(id).unwrap()
    }

    fn app(id: &str) -> Arc<App> {
        let info = json!({"id": id, "name": id.to_uppercase(), "summary": "", "pins": "local"});
        Arc::new(App::from_definition(&info).unwrap())
    }

    fn until(condition: impl Fn() -> bool) {
        let start = Instant::now();
        while !condition() {
            assert!(start.elapsed() < Duration::from_secs(5), "nothing happened");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Notes which local apps are built in a new version, then cancels.
    fn noting(written: &Arc<Mutex<Vec<String>>>) -> Step {
        let written = written.clone();
        Box::new(move |_, tree| {
            let new = versions(tree, registry::local_pins());
            let new = new.iter().filter(|(_, version)| *version == "9");
            lock(&written).push(new.map(|(app, _)| app.as_str()).collect());
            Err(Error::Cancelled)
        })
    }

    #[test]
    fn the_checkout_is_untouched_until_installed() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let builds = seen.clone();
        let case = Case::new(
            false,
            Box::new(move |_, tree| {
                lock(&builds).push(versions(tree, registry::shared_pins())["codex"].clone());
                Ok((false, "error: something else".into()))
            }),
        );
        let error = case.update(&[known("codex")]).unwrap_err();
        assert!(
            error
                .to_string()
                .ends_with("did not build; nothing was changed")
        );
        assert_eq!(error.details(), "error: something else");
        assert_eq!(*lock(&seen), ["9"]);
        assert_eq!(versions(&case.repo, registry::shared_pins())["codex"], "1");
        assert!(case.is_free());
    }

    #[test]
    fn one_broken_app_does_not_hold_back_the_other() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let builds = seen.clone();
        let case = Case::new(
            false,
            Box::new(move |_, tree| {
                let mut seen = lock(&builds);
                seen.push(versions(tree, registry::shared_pins()));
                if seen.len() == 2 {
                    return Err(Error::Cancelled);
                }
                let hash = "a".repeat(32);
                let log = format!("error: Cannot build '/nix/store/{hash}-codex-9.drv'.");
                Ok((false, log))
            }),
        );
        let result = case.update(&[known("codex"), known("claude")]);
        assert_eq!(result.unwrap_err(), Error::Cancelled);
        assert_eq!(
            *lock(&seen),
            [
                owned(&[("codex", "9"), ("claude", "9")]),
                owned(&[("codex", "1"), ("claude", "9")])
            ]
        );
        assert_eq!(
            versions(&case.repo, registry::shared_pins()),
            owned(&[("codex", "1"), ("claude", "2")])
        );
    }

    #[test]
    fn an_installed_update_keeps_edits_made_meanwhile() {
        let case = Case::new(false, Box::new(|_, _| Ok((true, String::new()))));
        let file = case.repo.join(registry::shared_pins());
        *lock(&case.machine.builds) = Box::new(move |_, _| {
            let edited = json!({"codex": {"version": "1", "hash": "a"}, "claude": {"version": "3", "sha256": "b"}});
            std::fs::write(&file, edited.to_string()).unwrap();
            Ok((true, String::new()))
        });
        let plan = case.update(&[known("codex")]).unwrap();
        assert_eq!(plan.updates[0].2, "9");
        assert_eq!(
            versions(&case.repo, registry::shared_pins()),
            owned(&[("codex", "9"), ("claude", "3")])
        );
        let events = history::fetch(&case.updater.state);
        assert_eq!(events[0].kind, HistoryKind::Update);
        assert_eq!(events[0].pins["codex"][1]["version"], "9");
    }

    #[test]
    fn the_copy_matches_what_nix_sees() {
        let case = Case::new(false, Box::new(|_, _| Err(Error::Cancelled)));
        let repo = &case.repo;
        std::fs::remove_file(repo.join(registry::local_pins())).unwrap(); // not committed
        std::fs::write(repo.join("new.nix"), "staged").unwrap();
        std::os::unix::fs::symlink("new.nix", repo.join("link")).unwrap();
        crate::utils::process::git(repo, &["add", "new.nix", "link"]).unwrap();
        std::fs::write(repo.join("new.nix"), "edited").unwrap();
        std::fs::write(repo.join("untracked"), "x").unwrap();
        let before = case.updater.fingerprint().unwrap();
        let copy = case.folder.path().join("copy");
        case.updater.stage(&copy).unwrap();
        assert_eq!(
            std::fs::read_to_string(copy.join("new.nix")).unwrap(),
            "edited"
        );
        assert!(copy.join("link").is_symlink());
        assert!(!copy.join("untracked").exists() && !copy.join(registry::local_pins()).exists());
        let other = Updater::new(
            copy,
            case.folder.path().into(),
            Control::default(),
            case.machine.clone(),
            Arc::new(|_| ()),
        );
        assert_eq!(other.fingerprint().unwrap(), before);
        std::fs::write(repo.join("new.nix"), "again").unwrap();
        assert_ne!(case.updater.fingerprint().unwrap(), before);
    }

    #[test]
    fn three_downloads_at_a_time() {
        let written = Arc::default();
        let case = Case::new(true, noting(&written));
        let apps = ["a", "b", "c", "d", "e"].map(app);
        let result = case.during(&apps[..4], || {
            until(|| case.running().len() == 3);
            assert!(case.updater.add(&apps[4])); // joins while the others download
            assert!(!case.updater.add(&apps[0]));
            // A paused download makes room, and waits for its turn afterwards.
            let first = case.running()[0].clone();
            let paused = case.updater.job(&app(&first)).unwrap().control;
            paused.pause();
            until(|| case.running().len() == 3 && !case.running().contains(&first));
            paused.resume();
            case.open(&["a", "b", "c", "d", "e"]);
        });
        assert_eq!(result.unwrap_err(), Error::Cancelled);
        assert_eq!(
            (*lock(&case.machine.most), lock(&written).clone()),
            (3, vec!["abcde".into()])
        );
        assert!(!case.updater.add(&apps[0]));
    }

    #[test]
    fn one_download_can_fail_or_be_cancelled() {
        let written = Arc::default();
        let case = Case::new(true, noting(&written));
        let [a, b, c] = ["a", "b", "c"].map(app);
        lock(&case.machine.broken).push("c".into());
        let state = |app: &App| case.updater.job(app).unwrap().state;
        let result = case.during(&[a.clone(), b], || {
            until(|| case.running().len() == 2);
            case.updater.add(&c);
            until(|| state(&c) == JobState::Failed);
            assert_eq!(case.updater.job(&c).unwrap().error, "C: no answer");
            assert!(case.updater.cancel_app(&a));
            until(|| state(&a) == JobState::Cancelled);
            case.open(&["b"]);
        });
        assert_eq!(result.unwrap_err(), Error::Cancelled);
        assert_eq!(*lock(&written), ["b"]);
    }

    #[test]
    fn one_can_leave_during_the_build() {
        let written: Arc<Mutex<Vec<String>>> = Arc::default();
        let (mut note, notes) = (noting(&written), written.clone());
        let case = Case::new(
            false,
            Box::new(move |updater, tree| {
                let result = note(updater, tree);
                if lock(&notes).len() > 1 {
                    return result;
                }
                assert!(updater.cancel_app(&app("a")));
                Ok((false, "terminated".into()))
            }),
        );
        let result = case.update(&[app("a"), app("b")]);
        assert_eq!(result.unwrap_err(), Error::Cancelled);
        assert_eq!(*lock(&written), ["ab", "b"]);
    }

    #[test]
    fn everything_can_be_cancelled() {
        let case = Case::new(true, Box::new(|_, _| unreachable!()));
        let result = case.during(&[app("a"), app("b")], || {
            until(|| case.running().len() == 2);
            case.updater.cancel();
        });
        assert_eq!(result.unwrap_err(), Error::Cancelled);
        assert!(case.running().is_empty() && case.is_free());
    }

    #[test]
    fn a_second_update_is_refused() {
        let case = Case::new(false, Box::new(|_, _| unreachable!()));
        let _turn = case.updater.take_turn().unwrap();
        let error = case.update(&[known("codex")]).unwrap_err();
        assert_eq!(error.to_string(), "Another update is already running");
    }

    #[test]
    fn nothing_starts_after_cancelling() {
        let case = Case::new(false, Box::new(|_, _| unreachable!()));
        case.updater.cancel();
        let mut command = std::process::Command::new("true");
        let result = case.updater.run(&mut command, None, "");
        assert_eq!(result.unwrap_err(), Error::Cancelled);
    }

    #[test]
    fn versions_of_the_system_come_first() {
        let case = Case::new(false, Box::new(|_, _| unreachable!()));
        let file = case.repo.join(pins::INSTALLED);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, r#"{"codex": "0.9.0"}"#).unwrap();
        let found = pins::installed_versions(&case.repo, &case.repo).unwrap();
        assert_eq!(
            (found["codex"].as_str(), found["happier"].as_str()),
            ("0.9.0", "1")
        );
    }

    #[test]
    fn changes_of_other_packages() {
        let diff = "Version changes:\n[U.]  #1  claude-code  2.1.1 -> 2.1.2\n[U*]  #2  mesa  26.1 -> 26.2\n\
            [C.]  #3  photocraft-sandboxed  <none> x2 -> <none>\nRemoved packages:\n[R.]  #1  chatgpt  26.1\n\
            [R.]  #2  unit-x.mount  <none>\nClosure size: 1 -> 2";
        assert_eq!(
            other_changes(diff, &[known("claude"), known("photocraft")]),
            ["mesa: 26.1 -> 26.2", "chatgpt: removed"]
        );
    }
}
