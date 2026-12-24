//! Check, download, build and install new releases of pinned apps.
//!
//! Every update is prepared in a copy of the checkout. The checkout itself
//! changes only once the new system is installed, so an update can be cancelled
//! at any point before that, and a rebuild keeps building the current versions
//! meanwhile.
//!
//! An app update changes only the app's entry in the versions file; nixpkgs and
//! flake.lock stay as they are. A system update (system.rs) moves those.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use std::{fs, io};

use crate::changes::machine::Machine;
use crate::changes::system::build_log::package_name;
use crate::config::paths;
use crate::nix::root::SUDO;
use crate::structures::{App, Emit, Event, Job};
use crate::utils::{Control, Error, Process, Result, last_chars, lock, process, stdin_from};

/// What a changed core limit does to a running build.
#[derive(Debug, Clone, PartialEq)]
pub enum CoresChange {
    /// It starts again.
    Restarted,
    /// It starts again after this package, which was built for so long.
    After(String, Duration),
}

#[derive(Default)]
pub struct UpdaterState {
    /// The one that builds, or whatever else runs.
    pub process: Option<Arc<Process>>,
    /// Two can run at the same time.
    started: Vec<Arc<Process>>,
    pub installing: bool,
    pub log: Vec<String>,
    /// In the order in which they joined.
    pub(super) jobs: Vec<(Arc<App>, Job)>,
    /// Can apps join; can they still leave.
    pub(super) open: bool,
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

impl UpdaterState {
    fn builds(&self) -> bool {
        self.building
            && self
                .process
                .as_ref()
                .is_some_and(|process| process.running())
    }

    /// Stop the build so that it starts again.
    fn interrupt(&mut self) {
        self.interrupted = true;
        if let Some(process) = &self.process {
            process.terminate();
        }
    }
}

/// Runs one update.
pub struct Updater {
    pub repo: PathBuf,
    pub(super) emit: Emit,
    /// The command that makes another one run as root.
    pub(super) privileged: Vec<String>,
    pub control: Control,
    pub state: PathBuf,
    pub machine: Arc<dyn Machine>,
    /// A system update: a changed core limit can wait for a long build.
    whole: bool,
    /// Where the mark of a running update is.
    turns: PathBuf,
    pub now: Mutex<UpdaterState>,
    pub(super) changed: Condvar,
}

/// Only one update runs at a time. The folder goes away with this value.
pub struct UpdateLock(PathBuf);

impl Drop for UpdateLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

/// Seconds after which starting a package again is a waste.
const LONG_BUILD: Duration = Duration::from_secs(120);

impl Updater {
    pub fn new(
        repo: PathBuf,
        state: PathBuf,
        control: Control,
        machine: Arc<dyn Machine>,
        emit: Emit,
    ) -> Self {
        Self {
            repo,
            emit,
            privileged: vec![SUDO.into()],
            control,
            state,
            machine,
            whole: false,
            turns: paths::runtime_path(),
            now: Default::default(),
            changed: Condvar::new(),
        }
    }

    pub fn privileged(mut self, command: &[&str]) -> Self {
        self.privileged = command.iter().map(|&word| word.into()).collect();
        self
    }

    #[cfg(test)]
    pub fn turns_in(mut self, folder: &std::path::Path) -> Self {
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
    pub fn now(&self) -> std::sync::MutexGuard<'_, UpdaterState> {
        lock(&self.now)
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
        for process in now
            .started
            .iter()
            .filter(|process| !now.installing && process.running())
        {
            process.terminate();
        }
    }

    /// Let a running build follow a changed core limit. Nix only takes it at the
    /// start, so the build starts again; finished packages stay. A package of a
    /// system update that was built for long is finished first unless `at_once`:
    /// starting it again would throw that time away. None when there is nothing
    /// to change.
    pub fn apply_cores(&self, at_once: bool) -> Option<CoresChange> {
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
            return Some(CoresChange::After(
                package_name(&path).into(),
                since.elapsed(),
            ));
        }
        now.interrupt();
        Some(CoresChange::Restarted)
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
    pub fn check(&self) -> Result<()> {
        if self.control.stopped() && !self.installing() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Start a program so that cancelling ends it.
    pub fn start(&self, command: &mut Command) -> Result<(Child, Arc<Process>)> {
        self.check()?;
        let name = command.get_program().to_string_lossy().into_owned();
        let started = command
            .spawn()
            .and_then(|child| Ok((Process::of(&child)?, child)));
        let (process, child) =
            started.map_err(|error| Error::new(format!("{name} could not be started: {error}")))?;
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
    pub fn run(
        &self,
        command: &mut Command,
        mut on_line: Option<&mut dyn FnMut(&str) -> bool>,
        stdin: &str,
    ) -> Result<i32> {
        command
            .stdin(stdin_from(stdin)?)
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let (mut child, _) = self.start(command)?;
        for line in child.stderr.take().into_iter().flat_map(process::lines) {
            if !on_line.as_mut().is_some_and(|take| take(&line)) {
                self.log(line.clone());
                self.emit(Event::Log(line));
            }
        }
        let code = process::exit_code(child.wait()?);
        self.check()?;
        Ok(code)
    }

    /// Run a command for what it prints.
    pub fn query(&self, command: &mut Command, message: &str) -> Result<String> {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let (child, _) = self.start(command)?;
        let output = child.wait_with_output()?;
        self.check()?;
        if !output.status.success() {
            return Err(Error::with_details(
                message,
                last_chars(&process::lossy(output.stderr), 4000),
            ));
        }
        Ok(process::lossy(output.stdout).trim().to_owned())
    }

    pub fn take_turn(&self) -> Result<UpdateLock> {
        let path = self.turns.join(format!(
            "nixos-smart-update-{}.lock",
            rustix::process::getuid().as_raw()
        ));
        match fs::create_dir(&path) {
            Ok(()) => Ok(UpdateLock(path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(Error::with_details(
                "Another update is already running",
                format!("If none is, remove {}", path.display()),
            )),
            Err(error) => Err(Error::new(format!(
                "{} cannot be created: {error}",
                path.display()
            ))),
        }
    }
}
