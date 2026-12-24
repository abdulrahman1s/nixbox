//! What a running update reports.

use std::sync::Arc;

use crate::apps::app::App;
use crate::nix::control::Progress;
use crate::nix::nixcache::Details;

/// One store path that a system update downloads or builds.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub build: bool,
    pub details: Details,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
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
    Step(crate::changes::planning::Step, f64, String),
    Board(Vec<Piece>),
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
    Trying(Option<(usize, usize)>),
    Proving,
    Asking,
    Ai(Part, String),
}

pub type Emit = Arc<dyn Fn(Event) + Send + Sync>;
