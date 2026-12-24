//! Pin the newest release of every shared app, without a window or a system.

use std::path::Path;
use std::process::ExitCode;

use serde_json::Value;

use crate::structures::{App, Release};
use crate::utils::{Error, Result, json as js, start_logging};

const USAGE: &str = "Pin the newest release of every shared app, without a window or a system.

  nixbox-pin apps.json versions.json

For a nightly job. `apps.json` is the list given to the module's `apps`
option; the ones with `\"pins\": \"local\"` are left alone.";

/// What an app offers now.
trait Releases {
    fn latest(&self, app: &App) -> Result<String>;
    fn resolve(&self, app: &App, version: &str) -> Result<Release>;
}

/// What the servers say.
struct LatestReleases;

impl Releases for LatestReleases {
    fn latest(&self, app: &App) -> Result<String> {
        app.latest()
    }

    fn resolve(&self, app: &App, version: &str) -> Result<Release> {
        app.resolve(version)
    }
}

fn unreadable(file: &Path, reason: impl std::fmt::Display) -> Error {
    Error::new(format!("{} cannot be used: {reason}", file.display()))
}

fn read(file: &Path) -> Result<Value> {
    let text = std::fs::read_to_string(file).map_err(|error| unreadable(file, error))?;
    serde_json::from_str(&text).map_err(|error| unreadable(file, error))
}

fn refresh(apps: &[App], file: &Path, offer: &dyn Releases, report: &dyn Fn(String)) -> Result<()> {
    let mut content = read(file)?;
    let before = content.clone();
    let pins = content
        .as_object_mut()
        .ok_or_else(|| unreadable(file, "it is no object"))?;
    for app in apps {
        let latest = offer.latest(app)?;
        if pins
            .get(&app.id)
            .is_none_or(|pin| js::text(pin, "version") != latest)
        {
            pins.insert(app.id.clone(), offer.resolve(app, &latest)?.pin);
        }
        report(format!("{}: {latest}", app.id));
    }
    if content != before {
        std::fs::write(file, js::to_pretty(&content)).map_err(|error| unreadable(file, error))?;
    }
    Ok(())
}

pub fn run(given: &[&Path]) -> ExitCode {
    start_logging("nixbox-pin");
    let [apps, versions] = given else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    match pin_all(apps, versions) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn pin_all(definitions: &Path, versions: &Path) -> Result<()> {
    let listed = read(definitions)?;
    let wanted = listed
        .as_array()
        .into_iter()
        .flatten()
        .filter(|info| js::text(info, "pins") != "local");
    let apps = wanted
        .map(App::from_definition)
        .collect::<Result<Vec<_>, _>>()?;
    refresh(&apps, versions, &LatestReleases, &|line| println!("{line}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    struct Two;

    impl Releases for Two {
        fn latest(&self, _app: &App) -> Result<String> {
            Ok("2".into())
        }

        fn resolve(&self, _app: &App, version: &str) -> Result<Release> {
            Ok(Release {
                pin: json!({"version": version, "hash": "h"}),
                downloads: vec![],
            })
        }
    }

    #[test]
    fn only_newer_ones_change() {
        let file = std::env::temp_dir().join(format!("nixbox-pin-{}.json", std::process::id()));
        std::fs::write(
            &file,
            r#"{"a": {"version": "1"}, "b": {"version": "2"}, "other": {"version": "5"}}"#,
        )
        .unwrap();
        let apps: Vec<App> = ["a", "b", "c"]
            .iter()
            .map(|id| App::from_definition(&json!({"id": id, "name": id, "summary": ""})).unwrap())
            .collect();
        refresh(&apps, &file, &Two, &|_| ()).unwrap();
        let wanted = json!({"a": {"version": "2", "hash": "h"}, "b": {"version": "2"}, "other": {"version": "5"}, "c": {"version": "2", "hash": "h"}});
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            js::to_pretty(&wanted)
        );
        std::fs::remove_file(&file).unwrap();
    }
}
