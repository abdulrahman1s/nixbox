//! Update single apps: download them side by side, build with all that work,
//! ask, and install.

use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use crate::apps::app::App;
use crate::apps::release;
use crate::apps::release::{Release, SourceError};
use crate::apps::version::is_newer;
use crate::changes::event::Event;
use crate::changes::history;
use crate::changes::outcome::{Outcome, Stop, failed, failed_with, unclean};
use crate::changes::pins::{Pins, installed_versions, pinned_version, read_pins, write_pins};
use crate::changes::updater::{Now, Updater};
use crate::nix::control::{Control, Progress, Transfer, Trouble};
use crate::nix::download::{fetch_to_store, partial_size};
use crate::util::files::resolved;
use crate::util::locks::hold_while;
use crate::util::text::{captures, end, every, group, is, regex};

const PARALLEL: usize = 3; // downloads at the same time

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

impl Now {
    pub(super) fn job(&self, app: &App) -> Option<&Job> {
        self.jobs.iter().find(|(other, _)| other.as_ref() == app).map(|(_, job)| job)
    }

    pub(super) fn job_mut(&mut self, app: &App) -> Option<&mut Job> {
        self.jobs.iter_mut().find(|(other, _)| other.as_ref() == app).map(|(_, job)| job)
    }

    pub(super) fn ready(&self) -> Vec<(Arc<App>, Value)> {
        let ready = self.jobs.iter().filter(|(_, job)| job.state == JobState::Ready);
        ready.filter_map(|(app, job)| Some((app.clone(), job.release.as_ref()?.pin.clone()))).collect()
    }

    pub(super) fn errors(&self) -> Vec<String> {
        self.jobs.iter().map(|(_, job)| job.error.clone()).filter(|error| !error.is_empty()).collect()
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

/// The apps whose own derivation failed, by name.
pub(crate) fn blame(apps: &[Arc<App>], log: &str) -> Vec<Arc<App>> {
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

impl Updater {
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
            file.size = file.size.or_else(|| release::remote_size(&file.url));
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
