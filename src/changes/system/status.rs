//! Which system is installed, and what waits to be.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use serde_json::Value;

use crate::changes::history;
use crate::config::paths;
use crate::config::settings::SETTINGS;
use crate::util::files::resolved;
use crate::util::text::{captures, group, regex};
use crate::util::{json as js, process};

/// Such a job leaves two files here: `rev`, the commit, and `status`, lines of
/// since=<seconds> and message=<text>.
static PREFETCHED: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
    let folder = SETTINGS.system.as_ref()?.prefetched.as_ref()?;
    (!folder.is_empty()).then(|| folder.into())
});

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

pub(super) fn read(file: &Path) -> String {
    fs::read_to_string(file).unwrap_or_default().trim().to_owned()
}

pub(super) fn left(name: &str) -> String {
    PREFETCHED.as_ref().map_or(String::new(), |folder| read(&folder.join(name)))
}

/// The commit that a background job has downloaded.
pub fn prefetched() -> Option<String> {
    Some(left("rev")).filter(|rev| !rev.is_empty())
}

/// `wanted`: the commit to install instead of the prefetched one.
pub fn status(repo: &Path, wanted: Option<&str>) -> Status {
    status_of(repo, wanted, prefetched(), &left("status"), &paths::system_profile())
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
pub(super) fn waits_for_restart(system: &Path) -> bool {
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
    use crate::changes::change::tests::{ALONE, commit};
    use crate::changes::machine::Machine;
    use crate::changes::system::tests::{Pair, write};
    use crate::changes::updater::Applied;
    use crate::nix::control::Control;
    use crate::util::locks::hold;
    use crate::util::process::git;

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
