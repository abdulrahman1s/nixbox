#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Transfer {
    Downloading,
    Paused,
    Reconnecting,
    /// For one of the slots.
    Waiting,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub state: Transfer,
    pub done: u64,
    pub total: Option<u64>,
    /// Bytes a second.
    pub speed: f64,
    /// Seconds until the next attempt.
    pub wait: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Merge,
    Sources,
    Read,
    Ask,
    Lookup,
}

/// Step, name, share of the whole bar; the shares follow the usual times.
pub const STEPS: [(Step, &str, f64); 5] = [
    (Step::Merge, "Get the new version", 0.05),
    (Step::Sources, "Download package sources", 0.30),
    (Step::Read, "Read your configuration", 0.40),
    (Step::Ask, "Ask the caches what they have", 0.10),
    (Step::Lookup, "Look up the downloads", 0.15),
];

impl Step {
    pub fn title(self) -> &'static str {
        STEPS
            .iter()
            .find(|(step, _, _)| *step == self)
            .map_or("", |(_, title, _)| title)
    }
}

/// How far the whole preparation is.
pub fn overall_progress(step: Step, fraction: f64) -> f64 {
    let before: f64 = STEPS
        .iter()
        .take_while(|(other, _, _)| *other != step)
        .map(|(_, _, share)| share)
        .sum();
    before
        + STEPS
            .iter()
            .find(|(other, _, _)| *other == step)
            .map_or(0.0, |(_, _, share)| share * fraction.min(1.0))
}
