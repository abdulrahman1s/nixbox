use serde_json::{Map, Value, json};

use super::Source;
use super::github::{fetch_release_notes, latest_tag, pin_extra_files, release_page, tags_between};
use crate::nix::prefetch_hash;
use crate::structures::{App, Notes, Release};
use crate::utils::{Error, Result, fill_template, find_all, group, http, regex};

/// The source of a GitHub repository: of its releases, or of its newest commit
/// where it has none or they are rare.
pub struct Repository;

impl Source for Repository {
    fn latest(&self, app: &App) -> Result<String> {
        if app.follow_commits {
            return Ok(fetch_commits(app)?.remove(0).0);
        }
        latest_tag(app)
    }

    fn resolve(&self, app: &App, version: &str) -> Result<Release> {
        let rev = find_rev(app, version)?;
        let mut pin = Map::from_iter([("version".to_owned(), json!(version))]);
        if app.follow_commits {
            pin.insert("rev".into(), json!(rev));
        }
        pin.insert(
            "hash".into(),
            json!(prefetch_hash(&archive_url(app, &rev), true)?),
        );
        pin.extend(pin_extra_files(app, &rev)?);
        Ok(Release {
            pin: Value::Object(pin),
            downloads: Vec::new(),
        })
    }

    fn url(&self, app: &App, version: &str) -> Result<String> {
        Ok(archive_url(app, &find_rev(app, version)?))
    }

    fn notes_url(&self, app: &App, version: &str) -> String {
        if app.follow_commits {
            return format!("https://github.com/{}/commits", app.repo);
        }
        release_page(app, version)
    }

    fn versions_between(&self, app: &App, installed: &str, latest: &str) -> Result<Vec<String>> {
        if app.follow_commits {
            return Ok(vec![latest.into()]);
        }
        tags_between(app, &app.pattern, installed, latest)
    }

    fn fetch_notes(&self, app: &App, version: &str) -> Result<Option<Notes>> {
        if app.follow_commits {
            return Ok(None);
        }
        fetch_release_notes(app, version)
    }
}

fn archive_url(app: &App, rev: &str) -> String {
    let name = if app.follow_commits {
        rev.to_owned()
    } else {
        format!("refs/tags/{rev}")
    };
    format!("https://github.com/{}/archive/{name}.tar.gz", app.repo)
}

/// The tag or commit of a version.
fn find_rev(app: &App, version: &str) -> Result<String> {
    if !app.follow_commits {
        return Ok(fill_template(&app.tag, version));
    }
    let commits = fetch_commits(app)?;
    let commit = commits.into_iter().find(|(other, _)| other == version);
    commit
        .map(|(_, commit)| commit)
        .ok_or_else(|| Error::new(format!("{} changed during the check; try again", app.repo)))
}

/// Versions and commits, newest first. The feed, unlike the API, has no hourly
/// limit.
fn fetch_commits(app: &App) -> Result<Vec<(String, String)>> {
    let url = format!("https://github.com/{}/commits.atom", app.repo);
    parse_commits(&app.repo, &String::from_utf8_lossy(&http::get(&url)?))
}

/// The time of day in a version tells commits of one day apart.
fn parse_commits(repo: &str, feed: &str) -> Result<Vec<(String, String)>> {
    let entry = regex!(
        r"(?s)Grit::Commit/([0-9a-f]{40})</id>.*?<updated>(\d{4}-\d\d-\d\d)T(\d\d):(\d\d)[^<]*Z</updated>"
    );
    let mut versions: Vec<(String, String)> = Vec::new();
    for found in find_all(entry, feed) {
        let [commit, day, hour, minute] = [1, 2, 3, 4].map(|number| group(&found, number));
        let version = format!("0-unstable-{day}.{hour}{minute}");
        if !versions.iter().any(|(other, _)| *other == version) {
            versions.push((version, commit.to_owned()));
        }
    }
    if versions.is_empty() {
        return Err(Error::new(format!("{repo} lists no commits")));
    }
    Ok(versions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nix::prefetch::tests::ANSWER;
    use crate::structures::app::tests::tool;
    use crate::utils::is_newer;

    #[test]
    fn source_of_a_release() {
        ANSWER.set(Some(|url, unpack| format!("{url} {unpack}")));
        let app = tool(json!({
            "type": "source", "repo": "o/tool", "extraFiles": {"logo": "a.png"},
        }));
        assert_eq!(
            app.resolve("1.2").unwrap().pin,
            json!({
                "version": "1.2",
                "hash": "https://github.com/o/tool/archive/refs/tags/v1.2.tar.gz true",
                "logo": "https://raw.githubusercontent.com/o/tool/v1.2/a.png false",
            })
        );
    }

    #[test]
    fn newest_commit() {
        let entry = |letter: &str, time: &str| {
            format!(
                "<entry><id>tag:github.com,2008:Grit::Commit/{}</id>\n<title>x</title><updated>{time}</updated></entry>",
                letter.repeat(40)
            )
        };
        let feed = format!(
            "<updated>2030-01-01T00:00:00Z</updated>{}{}",
            entry("b", "2026-02-03T14:05:06Z"),
            entry("a", "2026-02-03T09:00:00Z")
        );
        let found = parse_commits("o/tool", &feed).unwrap();
        assert_eq!(
            found,
            [
                ("0-unstable-2026-02-03.1405".into(), "b".repeat(40)),
                ("0-unstable-2026-02-03.0900".into(), "a".repeat(40)),
            ]
        );
        assert!(is_newer(&found[0].0, &found[1].0));
        assert!(parse_commits("o/tool", "<html>").is_err());

        let app = tool(json!({"type": "source", "repo": "o/tool", "follow": "commits"}));
        assert_eq!(
            archive_url(&app, "abc"),
            "https://github.com/o/tool/archive/abc.tar.gz"
        );
        assert_eq!(app.notes_url("x"), "https://github.com/o/tool/commits");
    }
}
