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
