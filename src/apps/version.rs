//! Comparing and finding versions.

use std::process::Command;

use fancy_regex::Regex;

use crate::apps::release::{Result, SourceError, wrong};
use crate::util::process;
use crate::util::text::{captures, group};

pub(crate) const VERSIONS: &str = r"\d+(?:\.\d+)+";

/// The numbers of a version, to compare them by. As text without leading
/// zeros, because some are longer than any number type.
pub fn version_key(version: &str) -> Vec<(usize, String)> {
    let numbers = version.split(|character: char| !character.is_ascii_digit()).filter(|digits| !digits.is_empty());
    numbers.map(|digits| digits.trim_start_matches('0')).map(|digits| (digits.len(), digits.to_owned())).collect()
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    version_key(candidate) > version_key(current)
}

pub(crate) fn newest<'a>(versions: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    // The first of equal ones.
    versions.into_iter().fold(None, |best, version| if best.is_none_or(|best| is_newer(version, best)) { Some(version) } else { best })
}

pub(crate) fn filled(template: &str, version: &str) -> String {
    template.replace("{v}", version)
}

/// Every released version of a GitHub repository, from its tags.
pub(crate) fn list_versions(repo: &str, tag: &str, pattern: &str) -> Result<Vec<String>> {
    // Git gives up on a silent server by itself; it has no limit for the whole.
    let done = process::run(
        Command::new("git")
            .args(["-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=20", "ls-remote", "--tags", "--refs"])
            .args([format!("https://github.com/{repo}"), filled(tag, "*")])
            .env("GIT_TERMINAL_PROMPT", "0"),
    )
    .map_err(|error| SourceError::new(format!("cannot start git: {error}")))?;
    if !done.worked() {
        return wrong(if done.err.contains("Could not resolve host") || done.err.contains("Failed to connect") {
            "cannot reach github.com; check your connection".into()
        } else {
            format!("cannot list the releases of {repo}")
        });
    }
    let tags = done.out.lines().map(|line| line.rsplit("refs/tags/").next().unwrap_or_default());
    Ok(tags.filter_map(|name| tag_version(name, tag, pattern)).collect())
}

/// The version in the name of a tag, if it is made like `tag`.
pub(crate) fn tag_version(name: &str, tag: &str, pattern: &str) -> Option<String> {
    let around = fancy_regex::escape(tag).replace(r"\{v\}", &format!("({pattern})"));
    let found = Regex::new(&format!(r"\A(?:{around})\z")).ok()?;
    captures(&found, name).map(|found| group(&found, 1).to_owned()).filter(|version| !version.is_empty())
}

/// The versions after the installed one, up to the latest, newest first.
pub fn versions_between(versions: &[String], installed: &str, latest: &str) -> Vec<String> {
    let mut found: Vec<String> = versions.iter().filter(|version| is_newer(version, installed) && !is_newer(version, latest)).cloned().collect();
    found.push(latest.into());
    found.sort();
    found.dedup();
    found.sort_by_key(|version| std::cmp::Reverse(version_key(version)));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("1.100.2", "1.99.9") && is_newer("123456789012345678901234567890", "9"));
        assert!(!is_newer("0.1.4", "0.9.1") && !is_newer("1.0", "1.0") && !is_newer("1.01", "1.1"));
        let versions = ["1.9", "1.10", "1.11", "1.12"].map(str::to_owned);
        assert_eq!(versions_between(&versions, "1.9", "1.11"), ["1.11", "1.10"]);
    }
}
