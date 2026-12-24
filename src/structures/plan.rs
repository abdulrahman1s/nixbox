use std::sync::Arc;

use crate::structures::App;

/// What installing the finished build changes, for the user to confirm.
#[derive(Debug, Clone, Default)]
pub struct UpdatePlan {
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

#[derive(Debug, Clone, Default)]
pub struct SystemPlan {
    pub changes: Vec<String>,
    /// It cannot be switched to while running.
    pub next_boot: bool,
    /// A new kernel; the running one stays until a restart.
    pub restart: bool,
    pub diff: String,
}

/// What is left to do for an update.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DownloadEstimate {
    /// Bytes left to download.
    pub size: u64,
    /// Packages to build here.
    pub builds: usize,
}
