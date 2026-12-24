use std::path::PathBuf;
use std::sync::Arc;

/// A finished build, for the user to confirm.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposal {
    pub heading: String,
    pub text: String,
    pub action: String,
    /// Title and content of what can be unfolded.
    pub details: (String, String),
}

impl Proposal {
    pub fn new(
        heading: String,
        paragraphs: &[String],
        action: &str,
        details: (&str, String),
    ) -> Self {
        Self {
            heading,
            text: paragraphs.join("\n\n"),
            action: action.into(),
            details: (details.0.into(), details.1),
        }
    }
}

pub type Confirm = Arc<dyn Fn(&Proposal) -> bool + Send + Sync>;

/// How a change ended.
#[derive(Debug, Clone, PartialEq)]
pub enum ChangeResult {
    /// `command` starts a terminal program, "" for others.
    Added {
        name: String,
        command: String,
        next_boot: bool,
    },
    Changed {
        name: String,
        next_boot: bool,
    },
    Undone {
        next_boot: bool,
    },
    Removed(Removed),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Removed {
    pub name: String,
    /// Its settings and data in the home folder, and their bytes.
    pub folders: Vec<(PathBuf, u64)>,
    /// Store paths that only it needed.
    pub paths: super::StorePaths,
}
