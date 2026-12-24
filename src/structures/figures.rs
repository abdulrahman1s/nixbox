use super::Metric;
use std::collections::BTreeMap;

/// What was used in some time; None is what could not be measured.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Figures {
    pub screen: Option<f64>,
    pub open: Option<f64>,
    pub cpu: Option<f64>,
    pub memory: Option<f64>,
    pub peak: Option<f64>,
    pub read: Option<f64>,
    pub written: Option<f64>,
    pub received: Option<f64>,
    pub sent: Option<f64>,
    pub opened: Option<f64>,
}

pub fn sum(old: Option<f64>, new: Option<f64>) -> Option<f64> {
    if old.is_none() && new.is_none() {
        None
    } else {
        Some(old.unwrap_or(0.0) + new.unwrap_or(0.0))
    }
}

fn most(old: Option<f64>, new: Option<f64>) -> Option<f64> {
    [old, new].into_iter().flatten().reduce(f64::max)
}

impl Figures {
    pub fn add(&mut self, new: &Figures) {
        for (old, new) in [
            (&mut self.screen, new.screen),
            (&mut self.open, new.open),
            (&mut self.cpu, new.cpu),
            (&mut self.memory, new.memory),
            (&mut self.read, new.read),
            (&mut self.written, new.written),
            (&mut self.received, new.received),
            (&mut self.sent, new.sent),
            (&mut self.opened, new.opened),
        ] {
            *old = sum(*old, new);
        }
        self.peak = most(self.peak, new.peak);
    }
}

/// What one app used, with the room it took when that was last measured.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Totals {
    pub app: String,
    /// `memory` is the average while the app was open.
    pub used: Figures,
    pub program: Option<f64>,
    pub data: Option<f64>,
}

impl Totals {
    pub fn value(&self, metric: Metric) -> Option<f64> {
        let used = &self.used;
        match metric {
            Metric::Screen => used.screen,
            Metric::Processor => used.cpu,
            Metric::Memory => used.memory,
            Metric::Internet => sum(used.received, used.sent),
            Metric::Disk => sum(used.read, used.written),
            Metric::Space => sum(self.program, self.data),
        }
    }
}

/// A bar of the chart. None where nothing was recorded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slot {
    pub start: f64,
    pub end: f64,
    pub value: Option<f64>,
}

/// The apps of a list with their value, largest first; those without one are left out.
pub fn rank(totals: &BTreeMap<String, Totals>, metric: Metric) -> Vec<(&Totals, f64)> {
    let mut found: Vec<_> = totals
        .values()
        .filter_map(|entry| Some((entry, entry.value(metric).filter(|value| *value > 0.0)?)))
        .collect();
    found.sort_by(|one, other| other.1.total_cmp(&one.1));
    found
}

/// Bytes on disk; None is what could not be measured.
#[derive(Debug, Clone, PartialEq)]
pub struct Space {
    pub app: String,
    pub program: Option<f64>,
    pub data: Option<f64>,
}
