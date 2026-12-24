//! Free space.

use std::path::Path;
use std::process::Command;

use crate::utils::{captures, group, process, regex};

const GIB: u64 = 1 << 30;

/// The space Btrfs guarantees, or None on another file system.
pub(crate) fn btrfs_free() -> Option<u64> {
    let done =
        process::run(Command::new("btrfs").args(["filesystem", "usage", "-b", "/nix"])).ok()?;
    group(
        &captures(regex!(r"Free \(estimated\):.*\(min: (\d+)\)"), &done.out)?,
        1,
    )
    .parse()
    .ok()
}

/// Free bytes of the file system that holds a path.
pub fn free_space(path: &Path) -> Option<u64> {
    let about = rustix::fs::statvfs(path).ok()?;
    Some(about.f_bavail * about.f_frsize)
}

/// Bytes of a file system. What only root may still write is not free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskSpace {
    pub total: u64,
    pub used: u64,
    pub free: u64,
}

pub fn disk_space(path: &Path) -> Option<DiskSpace> {
    let about = rustix::fs::statvfs(path).ok()?;
    Some(DiskSpace {
        total: about.f_blocks * about.f_frsize,
        used: about.f_blocks.saturating_sub(about.f_bfree) * about.f_frsize,
        free: about.f_bavail * about.f_frsize,
    })
}
