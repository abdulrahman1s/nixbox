use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CleanupKind {
    /// Older versions that still hold a removed app.
    Holding,
    Store,
    /// All old versions.
    Generations,
    /// Versions picked by hand.
    Versions,
    NixCache,
    Dev,
    Own,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CleanupItem {
    pub what: CleanupKind,
    pub title: String,
    pub about: String,
    /// What the user agrees to.
    pub warning: String,
    /// Bytes, None when it cannot be told beforehand.
    pub size: Option<u64>,
    pub detail: String,
    /// Numbers of system versions.
    pub versions: Vec<u32>,
    pub folders: Vec<PathBuf>,
    /// Packages.
    pub count: u64,
    /// Why it cannot be cleaned yet.
    pub later: String,
}

impl CleanupItem {
    pub fn new(what: CleanupKind, title: &str, about: &str, warning: &str) -> Self {
        Self {
            what,
            title: title.into(),
            about: about.into(),
            warning: warning.into(),
            size: None,
            detail: String::new(),
            versions: Vec::new(),
            folders: Vec::new(),
            count: 0,
            later: String::new(),
        }
    }

    pub fn empty(&self) -> bool {
        self.size.is_none_or(|size| size == 0)
            && self.versions.is_empty()
            && self.folders.is_empty()
            && self.later.is_empty()
    }
}

/// Store paths and their bytes.
pub type StorePaths = BTreeMap<String, u64>;
