use crate::utils::{format_duration, format_size};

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
    pub const ALL: [Metric; 6] = [
        Metric::Screen,
        Metric::Processor,
        Metric::Memory,
        Metric::Internet,
        Metric::Disk,
        Metric::Space,
    ];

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

    pub fn format(self, value: Option<f64>) -> String {
        match value {
            None => "not measured".into(),
            Some(value) if self.is_time() => format_duration(value),
            Some(value) => format_size(value),
        }
    }
}
