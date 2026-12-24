//! Everything an update does to the computer around it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use crate::apps::app::App;
use crate::apps::release::{Release, SourceError};
use crate::changes::outcome::{Outcome, failed};
use crate::changes::updater::Updater;
use crate::config::paths::PROFILE;
use crate::nix::control::{Control, Trouble};
use crate::nix::space::{btrfs_free, free_space};
use crate::util::files::resolved;
use crate::util::process;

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
        crate::changes::system::status::must_wait(system)
    }

    /// The Git address of the configuration on GitHub.
    fn address(&self, repo: &Path) -> Outcome<String> {
        // HTTPS: an SSH address may wait for a security key.
        Ok(format!("https://github.com/{}.git", crate::changes::github::repo_name(repo)?))
    }

    /// Everything a system update downloads; the derivation of the new system.
    fn fetch_system(&self, upgrade: &crate::changes::system::Upgrade, tree: &Path, ask: bool) -> Outcome<Option<String>> {
        upgrade.fetch(tree, ask)
    }

    /// Every installed package (change.rs).
    fn packages(&self, updater: &Updater, tree: &Path) -> Outcome<crate::changes::change::Listing> {
        crate::changes::change::packages(updater, tree)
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
