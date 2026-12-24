use serde_json::Value;

use super::github::{fetch_release_notes, pin_extra_files, tags_between};
use super::{Source, pinned};
use crate::structures::{App, Download, Notes, Release};
use crate::utils::{
    Error, Result, VERSION_PATTERN, fill_template, http, is_match, json as js, regex,
};

const REGISTRY: &str = "https://registry.npmjs.org";

pub struct Npm;

impl Source for Npm {
    fn latest(&self, app: &App) -> Result<String> {
        Ok(js::text(&fetch_package(app, "latest")?, "version").to_owned())
    }

    fn resolve(&self, app: &App, version: &str) -> Result<Release> {
        let package = fetch_package(app, version)?;
        let hash = js::text(&package["dist"], "integrity");
        if !is_match(regex!(r"\Asha512-[A-Za-z0-9+/]{86}==\z"), hash) {
            return Err(Error::new("the npm release has no valid checksum"));
        }
        Ok(pinned(
            version,
            pin_extra_files(app, &fill_template(&app.tag, version))?,
            Download {
                url: self.url(app, version)?,
                hash: hash.into(),
                size: None,
            },
        ))
    }

    fn url(&self, app: &App, version: &str) -> Result<String> {
        Ok(format!("{REGISTRY}/{0}/-/{0}-{version}.tgz", app.id))
    }

    fn notes_url(&self, app: &App, version: &str) -> String {
        format!("https://www.npmjs.com/package/{}/v/{version}", app.id)
    }

    fn versions_between(&self, app: &App, installed: &str, latest: &str) -> Result<Vec<String>> {
        if app.repo.is_empty() {
            return Ok(vec![latest.into()]);
        }
        tags_between(app, VERSION_PATTERN, installed, latest)
    }

    fn fetch_notes(&self, app: &App, version: &str) -> Result<Option<Notes>> {
        if app.repo.is_empty() {
            return Ok(None);
        }
        fetch_release_notes(app, version)
    }
}

fn fetch_package(app: &App, version: &str) -> Result<Value> {
    let url = format!("{REGISTRY}/{}/{version}", app.id);
    let package = http::get_json(&url)?;
    if js::text(&package, "version").is_empty() {
        return Err(Error::new(format!("{url} names no version")));
    }
    Ok(package)
}
