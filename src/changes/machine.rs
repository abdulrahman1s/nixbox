//! Everything an update does to the computer around it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use crate::changes::changer;
use crate::changes::system::update::SystemUpdate;
use crate::changes::system::{github, status};
use crate::changes::updater::Updater;
use crate::config::paths::PROFILE;
use crate::nix::space::{btrfs_free, free_space};
use crate::structures::{App, PackageListing, Release};
use crate::utils::{Control, Error, Result, process, resolve};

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
        free_space(Path::new("/nix")).is_some_and(|now| now < free)
            || btrfs_free().is_some_and(|now| now < guaranteed)
    }

    fn latest(&self, app: &App) -> Result<String> {
        app.latest()
    }

    fn resolve(&self, app: &App, version: &str) -> Result<Release> {
        app.resolve(version)
    }

    fn download(
        &self,
        updater: &Updater,
        app: &Arc<App>,
        release: &Release,
        control: &Control,
    ) -> Result<()> {
        updater.download(app, release, control)
    }

    /// The store path of the system that `tree` describes.
    fn evaluate(&self, updater: &Updater, tree: &Path) -> Result<String> {
        updater.evaluate(tree)
    }

    fn build(
        &self,
        updater: &Updater,
        tree: &Path,
        link: &Path,
        build: Build,
    ) -> Result<(bool, String)> {
        updater.build(tree, link, build)
    }

    fn diff(&self, system: &Path) -> String {
        let mut command = Command::new("nvd");
        command
            .args(["--color", "never", "diff"])
            .arg(resolve(&self.profile()))
            .arg(system);
        match process::run(&mut command) {
            Ok(done) => done.out,
            Err(error) => {
                log::warn!("The changed packages cannot be listed: {error}");
                String::new()
            }
        }
    }

    fn next_boot(&self, system: &Path, modules: bool) -> Result<bool> {
        waits_for_boot(&resolve(&self.profile()), system, modules)
    }

    fn install(&self, updater: &Updater, system: &Path, next_boot: bool) -> Result<bool> {
        updater.install(system, next_boot)
    }

    /// Whether a system can only start with the next boot (system.rs).
    fn must_wait(&self, system: &Path) -> bool {
        status::needs_reboot(system)
    }

    /// The Git address of the configuration on GitHub.
    fn address(&self, repo: &Path) -> Result<String> {
        // HTTPS: an SSH address may wait for a security key.
        Ok(format!(
            "https://github.com/{}.git",
            github::repo_name(repo)?
        ))
    }

    /// Everything a system update downloads; the derivation of the new system.
    fn fetch_system(
        &self,
        upgrade: &SystemUpdate,
        tree: &Path,
        ask: bool,
    ) -> Result<Option<String>> {
        upgrade.fetch(tree, ask)
    }

    /// Every installed package (change.rs).
    fn packages(&self, updater: &Updater, tree: &Path) -> Result<PackageListing> {
        changer::fetch_packages(updater, tree)
    }
}

/// This computer.
pub struct RealMachine;

impl Machine for RealMachine {}

/// Whether the build must wait for a restart. A small change must never carry a
/// system upgrade along. `modules`: it updates a kernel module, which waits for
/// a restart.
fn waits_for_boot(current: &Path, system: &Path, modules: bool) -> Result<bool> {
    let differs = |part: &&str| resolve(&system.join(part)) != resolve(&current.join(part));
    let changed: Vec<&str> = ["kernel", "kernel-modules"]
        .into_iter()
        .filter(differs)
        .collect();
    if modules && changed == ["kernel-modules"] {
        return Ok(true);
    }
    if !changed.is_empty() {
        return Err(Error::new(
            "Your configuration already holds a newer system that is not installed; run the system update first",
        ));
    }
    // Installed for the next boot already, e.g. a new NVIDIA driver.
    Ok(resolve(&current.join("kernel-modules"))
        != resolve(Path::new("/run/current-system/kernel-modules")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether to wait when these parts of the system differ.
    fn ask(changed: &[&str], modules: bool) -> Result<bool> {
        let folder = tempfile::tempdir()?;
        for system in ["old", "new"] {
            std::fs::create_dir(folder.path().join(system))?;
            for part in ["kernel", "kernel-modules"] {
                let version = if changed.contains(&part) {
                    system
                } else {
                    "same"
                };
                let file = folder.path().join(format!("{part}-{version}"));
                std::fs::write(&file, "")?;
                std::os::unix::fs::symlink(file, folder.path().join(system).join(part))?;
            }
        }
        waits_for_boot(
            &folder.path().join("old"),
            &folder.path().join("new"),
            modules,
        )
    }

    #[test]
    fn a_kernel_module_waits_for_a_restart() {
        assert!(ask(&["kernel-modules"], true).unwrap());
        for (changed, modules) in [
            (&["kernel-modules"][..], false),
            (&["kernel", "kernel-modules"], true),
        ] {
            let error = ask(changed, modules).unwrap_err();
            assert!(error.to_string().contains("system update first"));
        }
    }
}
