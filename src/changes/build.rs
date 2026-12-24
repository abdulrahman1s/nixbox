//! Building a system and making it the running one.

use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use crate::changes::machine::Build;
use crate::changes::updater::Updater;
use crate::config::paths::SYSTEM_ATTR;
use crate::nix::root::{DISMISSED, PKEXEC, ROOT_ENV};
use crate::nix::space::free_space;
use crate::structures::Event;
use crate::utils::{Error, Result, log_tail, process, resolve};

const GIB: u64 = 1 << 30;

/// Free space to begin with and to stop a build at, as `df` counts it and as
/// Btrfs guarantees it.
const START_FREE: (u64, u64) = (35 * GIB, 20 * GIB);

const STOP_FREE: (u64, u64) = (20 * GIB, 8 * GIB);

const BOOT_FREE: u64 = GIB / 4;

impl Updater {
    pub fn require_space(&self, extra: u64) -> Result<()> {
        if self
            .machine
            .short_of_space((START_FREE.0 + extra, START_FREE.1))
        {
            return Err(Error::new(
                "There is not enough free space to update safely. Free some on the Clean Up page",
            ));
        }
        Ok(())
    }

    /// Build the system, or something else, in `tree`; whether it worked, and
    /// the log.
    pub(super) fn build(&self, tree: &Path, link: &Path, build: Build) -> Result<(bool, String)> {
        let cores = self.control.cores();
        let mark = {
            let mut now = self.now();
            now.build_cores = cores;
            now.log.len()
        };
        let mut command = Command::new("nix");
        command
            .arg("build")
            .args(build.attributes.iter().map(|name| {
                if name.starts_with('/') {
                    name.clone()
                } else {
                    format!(".#{name}")
                }
            }));
        command
            .arg("--out-link")
            .arg(link)
            .args(["--no-update-lock-file", "--keep-going"])
            .current_dir(tree);
        if cores > 0 {
            command.args(["--cores", &cores.to_string()]);
        }
        command.args(if build.options.is_empty() {
            vec!["--print-build-logs"]
        } else {
            build.options
        });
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
            return Err(Error::new(
                "The build was stopped because the disk was filling up; nothing was changed",
            ));
        }
        Ok((code? == 0, self.now().log[mark..].join("\n")))
    }

    /// Build the system that `tree` describes.
    pub(super) fn build_system(&self, tree: &Path, link: &Path) -> Result<(bool, String)> {
        self.machine.build(
            self,
            tree,
            link,
            Build {
                attributes: vec![SYSTEM_ATTR.clone()],
                ..Build::default()
            },
        )
    }

    pub(super) fn evaluate(&self, tree: &Path) -> Result<String> {
        let mut command = Command::new("nix");
        command
            .args([
                "eval",
                "--raw",
                &format!(".#{}.outPath", *SYSTEM_ATTR),
                "--no-update-lock-file",
            ])
            .current_dir(tree);
        self.query(
            &mut command,
            "Your configuration has an error; fix it before updating",
        )
    }

    /// From here on nothing can be cancelled.
    pub fn begin_installing(&self) -> Result<()> {
        let mut now = self.now();
        if self.control.stopped() {
            return Err(Error::Cancelled);
        }
        now.installing = true;
        Ok(())
    }

    /// Activate the finished build. Fails unless it became the system; false
    /// when some service did not start again.
    pub(super) fn install(&self, system: &Path, next_boot: bool) -> Result<bool> {
        if free_space(Path::new("/boot")).is_some_and(|free| free < BOOT_FREE) {
            return Err(Error::new(
                "/boot is almost full; remove old system versions first",
            ));
        }
        self.begin_installing()?;
        self.emit(Event::Installing);
        let mut words = self.privileged.clone();
        words.extend(ROOT_ENV.map(str::to_owned));
        words.extend(
            [
                "/run/current-system/sw/bin/nixos-rebuild",
                if next_boot { "boot" } else { "switch" },
                "--no-reexec",
                "--store-path",
            ]
            .map(str::to_owned),
        );
        words.push(system.to_string_lossy().into_owned());
        let code = self.run(&mut process::command(&words), None, "")?;
        // The profile moves before services restart: past that point the new
        // system is installed even when a service failed.
        if resolve(&self.machine.profile()) != system {
            if self.privileged[0] == PKEXEC && code == DISMISSED {
                return Err(Error::Cancelled);
            }
            return Err(Error::with_details(
                "The update could not be installed; nothing was changed",
                log_tail(&self.now().log),
            ));
        }
        Ok(code == 0)
    }
}
