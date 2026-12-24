//! Finding things in text, and numbers for people.

use std::collections::HashSet;

use fancy_regex::{Match, Regex};

pub type Captures<'t> = fancy_regex::Captures<'t, str>;

/// A pattern that is made once.
macro_rules! regex {
    ($pattern:expr) => {{
        static PATTERN: std::sync::LazyLock<fancy_regex::Regex> = std::sync::LazyLock::new(|| {
            fancy_regex::Regex::new($pattern).expect("a valid pattern")
        });
        &*PATTERN
    }};
}

pub(crate) use regex;

/// A search that needs too many steps finds nothing.
pub fn find<'t>(pattern: &Regex, text: &'t str) -> Option<Match<'t>> {
    pattern.find(text).ok().flatten()
}

pub fn is_match(pattern: &Regex, text: &str) -> bool {
    pattern.is_match(text).unwrap_or(false)
}

pub fn captures<'t>(pattern: &Regex, text: &'t str) -> Option<Captures<'t>> {
    pattern.captures(text).ok().flatten()
}

/// Every place where the pattern is.
pub fn find_all<'t>(pattern: &'t Regex, text: &'t str) -> impl Iterator<Item = Captures<'t>> {
    pattern.captures_iter(text).map_while(Result::ok)
}

/// The text of a group, "" when it is not part of what was found.
pub fn group<'t>(found: &Captures<'t>, number: usize) -> &'t str {
    found.get(number).map_or("", |part| part.as_str())
}

/// The last `most` characters.
pub fn last_chars(text: &str, most: usize) -> &str {
    text.char_indices()
        .rev()
        .nth(most.saturating_sub(1))
        .map_or(text, |(at, _)| &text[at..])
}

/// The first `most` characters.
pub fn first_chars(text: &str, most: usize) -> &str {
    text.char_indices()
        .nth(most)
        .map_or(text, |(at, _)| &text[..at])
}

/// Letters and digits only, in lower case, to compare names by.
pub fn normalize(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .filter(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
        .collect()
}

/// `text` with single spaces.
pub fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn capitalize(text: &str) -> String {
    let mut rest = text.chars();
    rest.next().map_or(String::new(), |first| {
        first.to_uppercase().chain(rest).collect()
    })
}

/// "s" unless there is exactly one.
pub fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

/// `1,234,567`
pub fn thousands(number: u64) -> String {
    let digits = number.to_string();
    let mut found = String::new();
    for (place, digit) in digits.char_indices() {
        if place > 0 && (digits.len() - place).is_multiple_of(3) {
            found.push(',');
        }
        found.push(digit);
    }
    found
}

/// `61.2 MB`, "" for nothing.
pub fn human_size(size: u64) -> String {
    if size == 0 {
        return String::new();
    }
    let mut size = size as f64;
    for unit in ["B", "kB", "MB"] {
        if size < 1000.0 {
            return format_size(size, unit);
        }
        size /= 1000.0;
    }
    format_size(size, "GB")
}

fn format_size(size: f64, unit: &str) -> String {
    if unit == "B" || unit == "kB" || size >= 100.0 {
        format!("{size:.0} {unit}")
    } else {
        format!("{size:.1} {unit}")
    }
}

/// The same, with a word for nothing.
pub fn human_size_or(size: u64, nothing: &str) -> String {
    if size == 0 {
        nothing.into()
    } else {
        human_size(size)
    }
}

pub fn human_time(seconds: f64) -> String {
    if seconds < 60.0 {
        format!("{} s left", seconds.round_ties_even().max(1.0))
    } else if seconds < 3600.0 {
        format!("{} min left", (seconds / 60.0).round_ties_even())
    } else {
        format!("{:.1} h left", seconds / 3600.0)
    }
}

/// The names, and how many more there are.
pub fn join_some<T: AsRef<str>>(names: &[T], most: usize) -> String {
    let shown = names
        .iter()
        .take(most)
        .map(AsRef::as_ref)
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > most {
        format!("{shown} and {} more", names.len() - most)
    } else {
        shown
    }
}

/// Names of the apps, each once.
pub fn unique(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    names
        .into_iter()
        .filter(|name| seen.insert(name.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(
            [0, 999, 1500, 25_000_000, 100_000_000, 2_345_000_000_000].map(human_size),
            ["", "999 B", "2 kB", "25.0 MB", "100 MB", "2345 GB"]
        );
        assert_eq!(
            [0.2, 59.0, 150.0, 5400.0].map(human_time),
            ["1 s left", "59 s left", "2 min left", "1.5 h left"]
        );
        assert_eq!(
            [0, 999, 1000, 1_234_567].map(thousands),
            ["0", "999", "1,000", "1,234,567"]
        );
    }

    #[test]
    fn parts() {
        assert_eq!(
            (
                last_chars("aéb", 2),
                last_chars("ab", 5),
                first_chars("aéb", 2),
                first_chars("ab", 5)
            ),
            ("éb", "ab", "aé", "ab")
        );
        assert_eq!(
            (
                normalize("Hex-Tool_2"),
                capitalize("the x"),
                join_some(&["a", "b", "c"], 2)
            ),
            ("hextool2".into(), "The x".into(), "a, b and 1 more".into())
        );
    }
}
