use std::cmp::Reverse;

pub const VERSION_PATTERN: &str = r"\d+(?:\.\d+)+";

/// The numbers of a version, to compare them by. As text without leading
/// zeros, because some are longer than any number type.
pub fn version_key(version: &str) -> Vec<(usize, String)> {
    version
        .split(|character: char| !character.is_ascii_digit())
        .filter(|digits| !digits.is_empty())
        .map(|digits| digits.trim_start_matches('0'))
        .map(|digits| (digits.len(), digits.to_owned()))
        .collect()
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    version_key(candidate) > version_key(current)
}

/// The first of equal ones.
pub fn newest<'a>(versions: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    versions.into_iter().reduce(|newest, version| {
        if is_newer(version, newest) {
            version
        } else {
            newest
        }
    })
}

pub fn fill_template(template: &str, version: &str) -> String {
    template.replace("{v}", version)
}

/// The versions after the installed one, up to the latest, newest first.
pub fn versions_between(versions: &[String], installed: &str, latest: &str) -> Vec<String> {
    let mut found: Vec<String> = versions
        .iter()
        .filter(|version| is_newer(version, installed) && !is_newer(version, latest))
        .cloned()
        .collect();
    found.push(latest.into());
    found.sort();
    found.dedup();
    found.sort_by_cached_key(|version| Reverse(version_key(version)));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("1.100.2", "1.99.9"));
        assert!(is_newer("123456789012345678901234567890", "9"));
        assert!(!is_newer("0.1.4", "0.9.1") && !is_newer("1.0", "1.0") && !is_newer("1.01", "1.1"));
        let versions = ["1.9", "1.10", "1.11", "1.12"].map(str::to_owned);
        assert_eq!(versions_between(&versions, "1.9", "1.11"), ["1.11", "1.10"]);
    }
}
