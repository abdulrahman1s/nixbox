//! Which apps have a newer version.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::changes::pins;
use crate::config::paths::PROFILE;
use crate::config::registry;
use crate::structures::{App, AppStatus, CATEGORIES};
use crate::utils::{Result, cache, http, process};

/// Whether one of these store names is the app; a pin can outlive it.
fn is_present(app: &App, names: &[&str]) -> bool {
    let version = |name: &&str| {
        name.strip_prefix(app.pname())
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|rest| {
                rest.strip_prefix('v')
                    .unwrap_or(rest)
                    .starts_with(|first: char| first.is_ascii_digit())
            })
    };
    app.indirect || app.unpinned() || names.iter().any(version)
}

/// The state of every installed app, updates first.
pub fn fetch(repo: &Path, sizes: bool) -> Result<Vec<AppStatus>> {
    registry::register(repo);
    let installed = pins::installed_versions(repo, Path::new(PROFILE))?;
    let closure =
        process::run(Command::new("nix-store").args(["--query", "--requisites", PROFILE]))
            .map_or(String::new(), |done| done.out);
    let names: Vec<&str> = closure
        .split_whitespace()
        .filter_map(|path| path.rsplit('/').next()?.get(33..))
        .collect();
    let mut apps = registry::apps();
    apps.retain(|app| {
        !app.hidden
            && installed.contains_key(&app.id)
            && (names.is_empty() || is_present(app, &names))
    });
    let found = process::parallel_map(&apps, 8, |app| {
        let mut status = AppStatus::new(app.clone(), &installed[&app.id]);
        if !app.unpinned() {
            match app.latest() {
                Ok(latest) => status.latest = Some(latest),
                Err(error) => status.error = Some(error.to_string()),
            }
            if let Some(latest) = status
                .latest
                .as_ref()
                .filter(|_| sizes && status.outdated())
            {
                status.size = app.url(latest).ok().and_then(|url| http::remote_size(&url));
            }
        }
        status
    });
    Ok(sort(found))
}

type Known = Map<String, Value>;

/// Keep what a check found for the next start (cache.rs).
pub fn save(state: &Path, found: &[AppStatus]) {
    let mut known: Known =
        cache::load(state, "apps", &Value::Null).map_or_else(Known::new, |(known, _)| known);
    known.extend(found.iter().filter_map(|status| {
        Some((
            status.app.id.clone(),
            json!([status.latest.as_ref()?, status.size]),
        ))
    }));
    let kept: Known = found
        .iter()
        .filter_map(|status| Some((status.app.id.clone(), known.get(&status.app.id)?.clone())))
        .collect();
    cache::save(state, "apps", &kept, &Value::Null);
}

/// What the last check found, with the versions that are installed now, and
/// when it was.
pub fn load(state: &Path, repo: &Path) -> Option<(Vec<AppStatus>, f64)> {
    registry::register(repo);
    load_with(
        state,
        &pins::installed_versions(repo, Path::new(PROFILE)).ok()?,
    )
}

fn load_with(state: &Path, installed: &HashMap<String, String>) -> Option<(Vec<AppStatus>, f64)> {
    let (known, when) =
        cache::load::<HashMap<String, (String, Option<u64>)>>(state, "apps", &Value::Null)?;
    let status = |app: Arc<App>| {
        let mut status = AppStatus::new(app.clone(), installed.get(&app.id)?);
        match known.get(&app.id) {
            Some((latest, size)) => (status.latest, status.size) = (Some(latest.clone()), *size),
            None if !app.unpinned() => return None,
            None => (),
        }
        Some(status)
    };
    let found: Vec<AppStatus> = registry::apps()
        .into_iter()
        .filter(|app| !app.hidden)
        .filter_map(status)
        .collect();
    (!found.is_empty() && !known.is_empty()).then(|| (sort(found), when))
}

/// Updates first.
fn sort(mut found: Vec<AppStatus>) -> Vec<AppStatus> {
    found.sort_by_cached_key(|status| (!status.outdated(), status.app.name.to_lowercase()));
    found
}

/// The statuses of each category, without the empty ones.
pub fn group_by_category(found: &[AppStatus]) -> Vec<(&'static str, Vec<AppStatus>)> {
    let group = |name| {
        (
            name,
            found
                .iter()
                .filter(|status| status.app.category == name)
                .cloned()
                .collect::<Vec<_>>(),
        )
    };
    CATEGORIES
        .into_iter()
        .map(group)
        .filter(|(_, group)| !group.is_empty())
        .collect()
}
