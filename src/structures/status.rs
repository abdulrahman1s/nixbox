use std::sync::Arc;

use crate::structures::App;
use crate::utils::is_newer;

/// An app as it was at the last check.
#[derive(Debug, Clone)]
pub struct AppStatus {
    pub app: Arc<App>,
    pub installed: String,
    pub latest: Option<String>,
    pub size: Option<u64>,
    pub error: Option<String>,
}

impl AppStatus {
    pub fn new(app: Arc<App>, installed: &str) -> Self {
        Self {
            app,
            installed: installed.into(),
            latest: None,
            size: None,
            error: None,
        }
    }

    pub fn outdated(&self) -> bool {
        self.latest
            .as_ref()
            .is_some_and(|latest| is_newer(latest, &self.installed))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SystemStatus {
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
