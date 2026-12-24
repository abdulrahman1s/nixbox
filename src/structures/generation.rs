use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq)]
pub struct Generation {
    pub number: u32,
    pub path: PathBuf,
    pub time: f64,
    /// "NixOS 27.05, packages from 2026-12-01"
    pub system: String,
    pub kernel: String,
    pub running: bool,
    /// The one that starts with the computer.
    pub next: bool,
    pub booted: bool,
}

impl Generation {
    /// Whether it may be deleted.
    pub fn free(&self) -> bool {
        !(self.running || self.next || self.booted)
    }

    pub fn state(&self) -> &'static str {
        match (self.running, self.next, self.booted) {
            (false, true, _) => "After a restart",
            (true, _, _) => "Running now",
            (_, _, true) => "Until the restart",
            _ => "",
        }
    }
}

/// `1052–1087 and 1090`
pub fn format_ranges(numbers: &[u32]) -> String {
    let mut numbers = numbers.to_vec();
    numbers.sort_unstable();
    let mut found: Vec<(u32, u32)> = Vec::new();
    for number in numbers {
        match found.last_mut() {
            Some((_, last)) if number == *last + 1 => *last = number,
            _ => found.push((number, number)),
        }
    }
    let text = |(first, last): &(u32, u32)| match last - first {
        0 => first.to_string(),
        1 => format!("{first}, {last}"),
        _ => format!("{first}–{last}"),
    };
    let texts: Vec<String> = found.iter().map(text).collect();
    match texts.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}
