//! Which system is installed, and what waits to be.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use serde_json::Value;

use crate::config::{SETTINGS, paths};
use crate::structures::SystemStatus;
use crate::utils::{captures, group, json as js, process, regex, resolve};

/// Such a job leaves two files here: `rev`, the commit, and `status`, lines of
/// since=<seconds> and message=<text>.
static PREFETCHED: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
    let folder = SETTINGS.system.as_ref()?.prefetched.as_ref()?;
    (!folder.is_empty()).then(|| folder.into())
});

const BOOTED_MODULES: &str = "/run/booted-system/kernel-modules";

pub(super) fn read_trimmed(file: &Path) -> String {
    fs::read_to_string(file)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

pub(super) fn read_prefetched(name: &str) -> String {
    PREFETCHED
        .as_ref()
        .map_or(String::new(), |folder| read_trimmed(&folder.join(name)))
}

/// The commit that a background job has downloaded.
pub fn prefetched() -> Option<String> {
    Some(read_prefetched("rev")).filter(|rev| !rev.is_empty())
}

/// `wanted`: the commit to install instead of the prefetched one.
pub fn fetch(repo: &Path, wanted: Option<&str>) -> SystemStatus {
    fetch_from(
        repo,
        wanted,
        prefetched(),
        &read_prefetched("status"),
        &paths::system_profile(),
    )
}

fn fetch_from(
    repo: &Path,
    wanted: Option<&str>,
    waiting: Option<String>,
    told: &str,
    profile: &Path,
) -> SystemStatus {
    let version = read_trimmed(&profile.join("nixos-version"));
    let date = captures(regex!(r"\.(\d{4})(\d\d)(\d\d)\.(\w+)"), &version);
    let state: HashMap<&str, &str> = told
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect();
    let mut rev = wanted.map(str::to_owned).or_else(|| waiting.clone());
    if let Some(wanted) = &rev
        && process::git(repo, &["merge-base", "--is-ancestor", wanted, "HEAD"])
            .is_ok_and(|done| done.success())
    {
        // Pulled by hand but not installed: the lock is ahead of the system.
        let lock: Value =
            serde_json::from_str(&read_trimmed(&repo.join("flake.lock"))).unwrap_or_default();
        let nodes = &lock["nodes"];
        let node = nodes[js::text(&lock, "root")]["inputs"]["nixpkgs"]
            .as_str()
            .unwrap_or_default();
        let locked = js::text(&nodes[node]["locked"], "rev");
        if locked.is_empty()
            || date
                .as_ref()
                .is_none_or(|date| locked.starts_with(group(date, 4)))
        {
            rev = None;
        }
    }
    let theirs = rev == waiting;
    // The remark on local packages is about the prefetch, not the update.
    let message = state.get("message").copied().unwrap_or_default();
    let summary = message
        .split(" The working tree")
        .next()
        .unwrap_or_default()
        .split(" Some local")
        .next()
        .unwrap_or_default();
    SystemStatus {
        installed: version
            .split(".2")
            .next()
            .filter(|version| !version.is_empty())
            .unwrap_or("unknown")
            .into(),
        installed_date: date.map_or(String::new(), |date| {
            format!(
                "{}-{}-{}",
                group(&date, 1),
                group(&date, 2),
                group(&date, 3)
            )
        }),
        since: state
            .get("since")
            .and_then(|since| since.trim().parse().ok())
            .filter(|_| theirs)
            .unwrap_or(0.0),
        summary: if theirs {
            summary.into()
        } else {
            String::new()
        },
        restart: has_new_kernel(profile),
        rev,
    }
}

/// Whether the running kernel is not the one of a system.
pub(super) fn has_new_kernel(system: &Path) -> bool {
    let booted = Path::new(BOOTED_MODULES);
    booted.exists() && resolve(&system.join("kernel-modules")) != resolve(booted)
}

/// Version of the NVIDIA module in a system.
fn nvidia_version(system: &Path, modinfo: &dyn Fn(&Path) -> String) -> Option<String> {
    let mut folders = vec![resolve(&system.join("kernel-modules/lib/modules"))];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let (path, name) = (
                entry.path(),
                entry.file_name().to_string_lossy().into_owned(),
            );
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(path);
            } else if ["nvidia.ko", "nvidia.ko.xz", "nvidia.ko.zst", "nvidia.ko.gz"]
                .contains(&name.as_str())
            {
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
pub fn needs_reboot(system: &Path) -> bool {
    let modinfo = |file: &Path| {
        process::run(Command::new("modinfo").args(["-F", "version"]).arg(file))
            .map_or(String::new(), |done| done.out.trim().to_owned())
    };
    let loaded = read_trimmed(Path::new("/sys/module/nvidia/version"));
    !loaded.is_empty() && nvidia_version(system, &modinfo).is_some_and(|coming| coming != loaded)
}

#[cfg(test)]
mod tests {

    use super::super::update::tests::{Pair, write};
    use super::*;

    #[test]
    fn the_signature_next_to_the_module() {
        let folder = tempfile::tempdir().unwrap();
        let modules = folder.path().join("kernel-modules/lib/modules/7.3/video");
        write(
            &modules,
            &[
                ("nvidia.ko.cer", ""),
                ("nvidia.ko.xz", ""),
                ("nvidia-drm.ko.xz", ""),
            ],
        );
        let modinfo = |file: &Path| {
            if file.ends_with("nvidia.ko.xz") {
                "620.73".into()
            } else {
                "wrong".to_owned()
            }
        };
        assert_eq!(
            nvidia_version(folder.path(), &modinfo),
            Some("620.73".into())
        );
        assert_eq!(nvidia_version(&modules, &modinfo), None);
    }

    #[test]
    fn what_is_installed_and_what_waits() {
        let case = Pair::new();
        let (rev, profile) = (case.publish(), case.folder.path().join("profile"));
        write(&profile, &[("nixos-version", "27.05.20261201.c555305\n")]);
        let told = "since=100.5\nmessage=7 updates. Some local packages\n";
        let found = fetch_from(&case.mine, None, Some(rev.clone()), told, &profile);
        assert_eq!(
            (found.installed.as_str(), found.installed_date.as_str()),
            ("27.05", "2026-12-01")
        );
        assert_eq!(
            (found.rev, found.since, found.summary.as_str()),
            (Some(rev.clone()), 100.5, "7 updates.")
        );
        let found = fetch_from(&case.mine, Some("other"), Some(rev), told, &profile);
        assert_eq!(
            (found.rev.as_deref(), found.since, found.summary.as_str()),
            (Some("other"), 0.0, "")
        );
        // Nothing to compare with: what the checkout has is taken as installed.
        assert_eq!(
            fetch_from(&case.mine, Some(&case.head()), None, "", &profile).rev,
            None
        );
        assert_eq!(
            fetch_from(&case.mine, None, None, "", Path::new("/nowhere")).installed,
            "unknown"
        );
    }
}
