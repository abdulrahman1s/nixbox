use std::process::Command;

use fancy_regex::Regex;
use serde_json::{Map, Value, json};

use super::{Source, newest_or};
use crate::nix::prefetch_hash;
use crate::structures::{App, Download, Notes, Release};
use crate::utils::platform::{SYSTEM, X86_64};
use crate::utils::{
    Error, Result, captures, fill_template, first_chars, group, http, json as js, process,
    sri_from_hex, versions_between,
};

/// A file of a GitHub release.
pub struct Github;

impl Source for Github {
    fn latest(&self, app: &App) -> Result<String> {
        latest_tag(app)
    }

    fn resolve(&self, app: &App, version: &str) -> Result<Release> {
        let tag = fill_template(&app.tag, version);
        let release = http::get_json(&format!(
            "https://api.github.com/repos/{}/releases/tags/{tag}",
            app.repo
        ))?;
        let assets = release["assets"].as_array();
        let mut pin = Map::from_iter([("version".into(), json!(version))]);
        let (mut hashes, mut downloads) = (Map::new(), Vec::new());
        // The versions file can be shared with computers of another kind.
        for (system, name) in app.files(version) {
            let Some(asset) = assets
                .into_iter()
                .flatten()
                .find(|asset| js::text(asset, "name") == name)
            else {
                return Err(Error::new(format!("release {version} has no {name} yet")));
            };
            let url = file_url(app, version, &name);
            let hash = match js::text(asset, "digest").strip_prefix("sha256:") {
                Some(digest) => sri_from_hex(digest)?,
                None => prefetch_hash(&url, false)?,
            };
            if system == X86_64 {
                pin.insert("hash".into(), json!(hash));
            } else {
                hashes.insert(system.into(), json!(hash));
            }
            if system == SYSTEM {
                let size = asset["size"].as_u64();
                downloads.push(Download { url, hash, size });
            }
        }
        if !hashes.is_empty() {
            pin.insert("hashes".into(), Value::Object(hashes));
        }
        pin.extend(pin_extra_files(app, &tag)?);
        Ok(Release {
            pin: Value::Object(pin),
            downloads,
        })
    }

    fn url(&self, app: &App, version: &str) -> Result<String> {
        Ok(file_url(app, version, &app.own_file(version)?))
    }

    fn notes_url(&self, app: &App, version: &str) -> String {
        release_page(app, version)
    }

    fn versions_between(&self, app: &App, installed: &str, latest: &str) -> Result<Vec<String>> {
        tags_between(app, &app.pattern, installed, latest)
    }

    fn fetch_notes(&self, app: &App, version: &str) -> Result<Option<Notes>> {
        fetch_release_notes(app, version)
    }
}

fn file_url(app: &App, version: &str, file: &str) -> String {
    format!(
        "https://github.com/{}/releases/download/{}/{file}",
        app.repo,
        fill_template(&app.tag, version)
    )
}

/// The version of the newest release, for every source that uses GitHub.
pub(super) fn latest_tag(app: &App) -> Result<String> {
    if app.list_tags {
        let versions = list_versions(&app.repo, &app.tag, &app.pattern)?;
        return newest_or(versions.iter().map(String::as_str), || {
            format!("{} has no matching release", app.repo)
        });
    }

    // The web redirect, unlike the API, has no hourly limit.
    let url = format!("https://github.com/{}/releases/latest", app.repo);
    let location = http::retry(|| http::redirect(&url)).map_err(|error| match error {
        Error::Status { code, .. } => Error::Status {
            code,
            message: format!("{url} answered {code}"),
        },
        _ => Error::new("cannot reach github.com; check your connection"),
    })?;
    let location = location.unwrap_or_default();
    let name = location.rsplit('/').next().unwrap_or_default();
    parse_tag(name, &app.tag, &app.pattern).ok_or_else(|| {
        Error::new(format!(
            "{}'s latest release has an unexpected name",
            app.repo
        ))
    })
}

pub(super) fn release_page(app: &App, version: &str) -> String {
    format!(
        "https://github.com/{}/releases/tag/{}",
        app.repo,
        fill_template(&app.tag, version)
    )
}

pub(super) fn tags_between(
    app: &App,
    pattern: &str,
    installed: &str,
    latest: &str,
) -> Result<Vec<String>> {
    if !app.all_notes {
        return Ok(vec![latest.into()]);
    }
    let versions = list_versions(&app.repo, &app.tag, pattern)?;
    Ok(versions_between(&versions, installed, latest))
}

pub(super) fn fetch_release_notes(app: &App, version: &str) -> Result<Option<Notes>> {
    let url = format!(
        "https://api.github.com/repos/{}/releases/tags/{}",
        app.repo,
        fill_template(&app.tag, version)
    );
    let release = match http::get_json(&url) {
        Err(error) if error.status() == Some(404) => return Ok(None), // tagged, but never released
        release => release?,
    };
    let text = js::text(&release, "body").replace("\r\n", "\n");
    let text = text.trim();
    if js::flag(&release, "prerelease", false) || text.is_empty() {
        return Ok(None);
    }
    Ok(Some(Notes {
        version: version.into(),
        date: first_chars(js::text(&release, "published_at"), 10).into(),
        text: text.into(),
    }))
}

/// `rev`: the tag or commit.
pub(super) fn pin_extra_files(app: &App, rev: &str) -> Result<Vec<(String, Value)>> {
    let pin = |(name, path): &(String, String)| {
        let url = format!(
            "https://raw.githubusercontent.com/{}/{rev}/{path}",
            app.repo
        );
        Ok((name.clone(), json!(prefetch_hash(&url, false)?)))
    };
    app.extra_files.iter().map(pin).collect()
}

fn list_versions(repo: &str, tag: &str, pattern: &str) -> Result<Vec<String>> {
    // Git gives up on a silent server by itself; it has no limit for the whole.
    let output = process::run(
        Command::new("git")
            .args(["-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=20"])
            .args(["ls-remote", "--tags", "--refs"])
            .arg(format!("https://github.com/{repo}"))
            .arg(fill_template(tag, "*"))
            .env("GIT_TERMINAL_PROMPT", "0"),
    )
    .map_err(|error| Error::new(format!("cannot start git: {error}")))?;

    if !output.success() {
        let offline = ["Could not resolve host", "Failed to connect"];
        return Err(if offline.iter().any(|text| output.err.contains(text)) {
            Error::new("cannot reach github.com; check your connection")
        } else {
            Error::new(format!("cannot list the releases of {repo}"))
        });
    }

    let tags = output
        .out
        .lines()
        .map(|line| line.rsplit("refs/tags/").next().unwrap_or_default());
    Ok(tags
        .filter_map(|name| parse_tag(name, tag, pattern))
        .collect())
}

/// The version in the name of a tag, if it is made like `template`.
fn parse_tag(name: &str, template: &str, pattern: &str) -> Option<String> {
    let template = fancy_regex::escape(template).replace(r"\{v\}", &format!("({pattern})"));
    let pattern = Regex::new(&format!(r"\A(?:{template})\z")).ok()?;
    let found = captures(&pattern, name)?;
    Some(group(&found, 1).to_owned()).filter(|version| !version.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::registry::find;

    #[test]
    fn versions_of_tags() {
        let version = |id: &str, name: &str| {
            let app = find(id).unwrap();
            parse_tag(name, &app.tag, &app.pattern)
        };
        assert_eq!(version("happier", "cli-v0.2.28").as_deref(), Some("0.2.28"));
        assert_eq!(version("happier", "cli-v0.2.28-dev.12"), None);
        assert_eq!(version("sklauncher", "v5.0.1"), None);
    }
}
