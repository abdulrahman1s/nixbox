//! What a running update reports.

use std::sync::Arc;

use crate::structures::{App, Progress, Step};

/// One store path that a system update downloads or builds.
#[derive(Debug, Clone, PartialEq)]
pub struct PackageTask {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub build: bool,
    pub details: PackageDetails,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerPart {
    Thinking,
    Answer,
    Problem,
}

/// What a running update reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Log(String),
    // About one app of several.
    Waiting(Arc<App>),
    Checking(Arc<App>),
    /// Without an app for a system update.
    Downloading(Option<Arc<App>>, Progress),
    Downloaded(Arc<App>),
    Failed(Arc<App>, String),
    Cancelled(Arc<App>),
    // About the whole.
    Preparing,
    /// A step of working out a system update, how far it is, and words about it.
    Step(Step, f64, String),
    Board(Vec<PackageTask>),
    Pieces(Vec<String>, f64),
    Importing,
    /// How many of how many packages, when that is known.
    Building(Option<(u64, u64)>),
    Paused,
    Installing,
    // About a change to the configuration.
    Finding,
    Found(String),
    Inspecting,
    /// The attempt, and how many there can be.
    Thinking(Option<(usize, usize)>),
    /// This assistant compares what an app may use with what it needs.
    Comparing(&'static str),
    Trying(Option<(usize, usize)>),
    Proving,
    Asking,
    Ai(AnswerPart, String),
}

pub type Emit = Arc<dyn Fn(Event) + Send + Sync>;

/// For the board: where an archive comes from, its unpacked size and needs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PackageDetails {
    pub host: String,
    pub unpacked: u64,
    pub needs: Vec<String>,
}
