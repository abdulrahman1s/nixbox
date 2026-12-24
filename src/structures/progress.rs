use std::sync::Arc;

use crate::structures::App;
use crate::utils::{human_size, human_size_or, human_time};

/// The more telling ones first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Transfer {
    Downloading,
    Reconnecting,
    Paused,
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

impl Progress {
    /// One line about a download.
    pub fn describe(&self) -> String {
        let done = human_size_or(self.done, "0 MB");
        let amount = match self.total {
            Some(total) if total > 0 => format!("{done} of {}", human_size(total)),
            _ => done,
        };
        match self.state {
            Transfer::Waiting => return format!("Waiting · {amount}"),
            Transfer::Paused => return format!("Paused at {amount}"),
            Transfer::Reconnecting => {
                return format!(
                    "Connection lost, trying again in {} s · {amount}",
                    self.wait
                );
            }
            Transfer::Downloading => (),
        }
        let mut parts = vec![amount];
        if self.speed > 0.0 {
            parts.push(format!("{}/s", human_size(self.speed as u64)));
            if let Some(total) = self.total.filter(|total| *total > self.done) {
                parts.push(human_time((total - self.done) as f64 / self.speed));
            }
        }
        parts.join(" · ")
    }

    /// The same as captions and values.
    pub fn figures(&self) -> [(&'static str, String); 4] {
        let left = self.total.unwrap_or(0).saturating_sub(self.done);
        let speed = match self.state {
            Transfer::Paused => "Paused".into(),
            Transfer::Reconnecting => format!("Retry in {} s", self.wait),
            _ if self.speed > 0.0 => format!("{}/s", human_size(self.speed as u64)),
            _ => "…".into(),
        };
        let time = if self.speed > 0.0 && left > 0 {
            let time = human_time(left as f64 / self.speed);
            time.trim_end_matches(" left").into()
        } else {
            "…".into()
        };
        [
            ("Downloaded", human_size_or(self.done, "0 MB")),
            ("Remaining", human_size_or(left, "0 MB")),
            ("Speed", speed),
            ("Time left", time),
        ]
    }

    pub fn is_done(&self) -> bool {
        self.total.is_some_and(|total| self.done >= total)
    }
}

/// Downloads that run side by side, without an app for the system.
pub type Transfers = Vec<(Option<Arc<App>>, Progress)>;

/// One line about all downloads.
pub fn describe_transfers(running: &Transfers) -> String {
    if let [(app, progress)] = running.as_slice() {
        let name = app.as_ref().map_or("System", |app| &app.name);
        return format!("{name}: {}", progress.describe());
    }
    let all: Vec<&Progress> = running.iter().map(|(_, progress)| progress).collect();
    let mut going: Vec<&Progress> = all
        .iter()
        .copied()
        .filter(|progress| !progress.is_done())
        .collect();
    if going.is_empty() {
        going.clone_from(&all);
    }
    let Some(first) = going.iter().min_by_key(|progress| progress.state) else {
        return String::new();
    };
    let together = Progress {
        state: first.state,
        wait: first.wait,
        done: all.iter().map(|progress| progress.done).sum(),
        total: all.iter().map(|progress| progress.total).sum(),
        speed: going.iter().map(|progress| progress.speed).sum(),
    };
    format!("{} apps: {}", all.len(), together.describe())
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

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(state: Transfer, done: u64, total: Option<u64>, speed: f64) -> Progress {
        Progress {
            state,
            done,
            total,
            speed,
            wait: 3,
        }
    }

    #[test]
    fn one_line() {
        const MB: u64 = 1_000_000;
        for (state, speed, wanted) in [
            (
                Transfer::Downloading,
                2_500_000.0,
                "25.0 MB of 100 MB · 2.5 MB/s · 30 s left",
            ),
            (Transfer::Paused, 0.0, "Paused at 25.0 MB of 100 MB"),
            (
                Transfer::Reconnecting,
                0.0,
                "Connection lost, trying again in 3 s · 25.0 MB of 100 MB",
            ),
        ] {
            let one = progress(state, 25 * MB, Some(100 * MB), speed);
            assert_eq!(one.describe(), wanted);
        }
        let two = vec![
            (None, progress(Transfer::Waiting, 0, Some(MB), 0.0)),
            (None, progress(Transfer::Downloading, MB, Some(3 * MB), 1e6)),
        ];
        assert_eq!(
            describe_transfers(&two),
            "2 apps: 1.0 MB of 4.0 MB · 1.0 MB/s · 3 s left"
        );
    }

    #[test]
    fn figures() {
        let one = progress(Transfer::Downloading, 0, Some(5_000_000), 1e6);
        assert_eq!(
            one.figures().map(|(_, value)| value),
            ["0 MB", "5.0 MB", "1.0 MB/s", "5 s"]
        );
    }
}
