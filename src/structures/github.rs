use serde::{Deserialize, Serialize};

use crate::utils::{now, plural};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheState {
    Ready,
    Building,
    Failed,
    Waiting,
    /// There is no cache to ask.
    Uncached,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Commit {
    pub sha: String,
    pub date: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionChange {
    pub name: String,
    pub old: String,
    pub new: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GithubStatus {
    /// Not in the checkout yet, newest first.
    pub commits: Vec<Commit>,
    /// GitHub's newest commit, None when we have it.
    pub tip: Option<String>,
    /// Of the newest commit.
    pub cache: CacheState,
    /// When its build started.
    pub since: i64,
    /// Web page of that build.
    pub run: String,
    /// The newest commit that needs no compiling.
    pub ready: Option<String>,
    /// Inputs and app pins, up to `ready` or else `tip`.
    pub changes: Vec<VersionChange>,
    /// Nightly updates that failed in a row.
    pub failures: usize,
    /// Web page of the last one.
    pub failure: String,
    /// The checkout has commits GitHub lacks.
    pub unpushed: bool,
    /// Of the newest commit's lock file.
    pub digest: String,
}

impl GithubStatus {
    pub fn nothing_new() -> Self {
        Self {
            commits: Vec::new(),
            tip: None,
            cache: CacheState::Waiting,
            since: 0,
            run: String::new(),
            ready: None,
            changes: Vec::new(),
            failures: 0,
            failure: String::new(),
            unpushed: false,
            digest: String::new(),
        }
    }
}

/// A title and a text about the newest commit.
pub fn describe_status(state: &GithubStatus) -> (&'static str, String) {
    if state.tip.is_none() {
        return (
            "Your configuration has everything from GitHub",
            String::new(),
        );
    }
    let new = format!(
        "{} new commit{}",
        state.commits.len(),
        plural(state.commits.len())
    );
    let minutes = ((now() as i64 - state.since) / 60).max(0);
    let started = if minutes >= 60 {
        format!("{} h {}", minutes / 60, minutes % 60)
    } else {
        minutes.to_string()
    };
    match state.cache {
        CacheState::Ready => (
            "The newest version is built and in your cache",
            format!("{new}. Almost nothing has to be compiled here."),
        ),
        CacheState::Building => (
            "GitHub is building the newest version",
            format!(
                "{new}, started {started} min ago. Once it is done, your computer only downloads it."
            ),
        ),
        CacheState::Failed => (
            "GitHub could not build the newest version",
            format!("{new}. Updating to it now may fail, or compile a lot here."),
        ),
        CacheState::Waiting => (
            "GitHub has not built the newest version yet",
            format!("{new}. Updating to it now may compile a lot here."),
        ),
        CacheState::Uncached => ("A newer version is on GitHub", format!("{new}.")),
    }
}
