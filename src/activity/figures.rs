//! What is recorded, and how it is written for people.

use super::store::midnight;
use crate::history::shown_time;

/// A use of something that a permission allows.
pub struct Access {
    pub kind: &'static str,
    pub title: &'static str,
    /// The permission in app.json.
    pub permission: &'static str,
}

const fn access(kind: &'static str, title: &'static str, permission: &'static str) -> Access {
    Access { kind, title, permission }
}

pub const ACCESSES: [Access; 7] = [
    access("camera", "Camera", "webcam"),
    access("microphone", "Microphone", "audio"),
    access("screen", "Screen sharing", "portals"),
    access("usb", "USB devices", "usb"),
    access("u2f", "Security keys", "u2f"),
    access("controller", "Game controllers", "controller"),
    access("kvm", "Virtual machines", "kvm"),
];

pub fn about(kind: &str) -> Option<&'static Access> {
    ACCESSES.iter().find(|access| access.kind == kind)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    Screen,
    Processor,
    Memory,
    Internet,
    Disk,
    Space,
}

impl Metric {
    pub const ALL: [Metric; 6] = [Metric::Screen, Metric::Processor, Metric::Memory, Metric::Internet, Metric::Disk, Metric::Space];

    pub fn title(self) -> &'static str {
        match self {
            Metric::Screen => "Screen Time",
            Metric::Processor => "Processor",
            Metric::Memory => "Memory",
            Metric::Internet => "Internet",
            Metric::Disk => "Disk Activity",
            Metric::Space => "Disk Space",
        }
    }

    /// What is counted.
    pub fn text(self) -> &'static str {
        match self {
            Metric::Screen => "Time in front of you",
            Metric::Processor => "Processor time, as if by a single core",
            Metric::Memory => "Memory in use, on average",
            Metric::Internet => "Received and sent",
            Metric::Disk => "Read and written",
            Metric::Space => "Taken by apps and their data",
        }
    }

    pub fn columns(self) -> &'static [&'static str] {
        match self {
            Metric::Screen => &["screen"],
            Metric::Processor => &["cpu"],
            Metric::Memory => &["memory"],
            Metric::Internet => &["received", "sent"],
            Metric::Disk => &["read", "written"],
            Metric::Space => &["program", "data"],
        }
    }

    pub fn is_time(self) -> bool {
        matches!(self, Metric::Screen | Metric::Processor)
    }

    pub fn shown(self, value: Option<f64>) -> String {
        match value {
            None => "not measured".into(),
            Some(value) if self.is_time() => duration(value),
            Some(value) => size(value),
        }
    }
}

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
    if old.is_none() && new.is_none() { None } else { Some(old.unwrap_or(0.0) + new.unwrap_or(0.0)) }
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

pub fn size(mut bytes: f64) -> String {
    for unit in ["B", "kB", "MB", "GB"] {
        if bytes < 999.5 {
            return if unit == "B" || unit == "kB" || bytes >= 99.95 { format!("{bytes:.0} {unit}") } else { format!("{bytes:.1} {unit}") };
        }
        bytes /= 1000.0;
    }
    format!("{bytes:.1} TB")
}

pub fn duration(seconds: f64) -> String {
    if seconds > 0.0 && seconds < 1.0 {
        return "under 1 s".into();
    }
    if seconds < 59.5 {
        return format!("{seconds:.0} s");
    }
    match (seconds / 60.0).round() as u64 {
        minutes @ ..60 => format!("{minutes} min"),
        minutes if minutes.is_multiple_of(60) => format!("{} h", minutes / 60),
        minutes => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

/// `today 14:05`, `yesterday 9:00`, `3 December, 14:05`.
pub fn moment(when: f64, now: f64) -> String {
    let clock = shown_time(when, "%H:%M");
    let day = midnight(when, 0);
    if day == midnight(now, 0) {
        format!("today {clock}")
    } else if day == midnight(now, -1) {
        format!("yesterday {clock}")
    } else {
        format!("{}, {clock}", shown_time(when, "%-d %B"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::store::HOUR;
    use crate::history::now;

    #[test]
    fn in_words() {
        assert_eq!([0.0, 0.2, 59.4, 59.6, 3599.0, 7200.0, 7260.0].map(duration), ["0 s", "under 1 s", "59 s", "1 min", "1 h", "2 h", "2 h 1 min"]);
        assert_eq!([0.0, 999.7, 1.5e6, 99.97e6, 2.0e12].map(size), ["0 B", "1 kB", "1.5 MB", "100 MB", "2.0 TB"]);
        let noon = midnight(now(), 0) + 12.0 * HOUR as f64;
        assert_eq!((moment(noon, noon + 60.0), moment(midnight(noon, -1), noon)), ("today 12:00".into(), "yesterday 00:00".into()));
        assert!(moment(midnight(noon, -9), noon).ends_with(", 00:00"));
    }
}
