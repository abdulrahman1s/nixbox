//! What the NixOS module says about this computer (nix/module.nix).
//!
//! Everything that differs between two configurations is in this file.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::{Map, Value};

#[cfg(not(test))]
pub const FILE: &str = "/etc/nixbox/config.json";

#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// The checkout of the NixOS configuration.
    pub flake: String,
    /// nixosConfigurations.<this>
    pub configuration: String,
    /// Which file of the checkout holds an app's pin. The first belongs to this
    /// computer and changes only when asked. The second, if there is one, is
    /// also refreshed elsewhere, for example by a nightly job.
    pub pins: String,
    pub shared_pins: Option<String>,
    /// See registry::define.
    pub apps: Vec<Value>,
    /// A folder of the checkout.
    pub added_apps: String,
    /// Whether windowed apps can be added.
    pub sandbox: bool,
    /// Further presets of that sandbox: what they allow.
    pub permissions: Map<String, Value>,
    /// Where a home folder that is emptied at boot keeps its data.
    pub persist_root: Option<String>,
    /// What is recorded about apps, None when nothing is (recorder.rs).
    pub activity: Option<Activity>,
    /// The system update, None when it is off.
    pub system: Option<System>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            flake: String::new(),
            configuration: "default".into(),
            pins: "nixbox/versions.json".into(),
            shared_pins: None,
            apps: Vec::new(),
            added_apps: "added-apps".into(),
            sandbox: false,
            permissions: Map::new(),
            persist_root: None,
            activity: None,
            system: None,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct System {
    pub repo: Option<String>,
    pub branch: Option<String>,
    pub cache: Option<String>,
    pub cache_digest: Option<String>,
    pub cache_workflow: Option<String>,
    pub update_workflow: Option<String>,
    pub prefetched: Option<String>,
    pub prefetched_system: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Activity {
    /// Days after which it is forgotten.
    pub keep_days: u32,
    /// By id.
    pub apps: BTreeMap<String, InstalledApp>,
}

impl Default for Activity {
    fn default() -> Self {
        Activity {
            keep_days: 90,
            apps: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct InstalledApp {
    /// What its sandbox is called.
    pub name: Option<String>,
    /// Store path.
    pub package: String,
    /// Its files and folders in the home folder.
    pub data: Vec<String>,
}

impl Settings {
    /// What a further preset allows, None for one the sandbox does not have.
    pub fn permission(&self, name: &str) -> Option<&str> {
        self.permissions
            .get(name)
            .map(|text| text.as_str().unwrap_or_default())
    }
}

/// Tests never read the settings of the computer they run on.
#[cfg(test)]
fn load() -> Settings {
    serde_json::from_str(include_str!("../../tests/config.json"))
        .expect("the settings of the tests")
}

#[cfg(not(test))]
fn load() -> Settings {
    let file = std::env::var("NIXBOX_CONFIG")
        .ok()
        .filter(|file| !file.is_empty())
        .unwrap_or_else(|| FILE.into());
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Settings::default(),
        Err(error) => stop(&file, &error.to_string()),
    };
    serde_json::from_str(&text).unwrap_or_else(|error| stop(&file, &error.to_string()))
}

#[cfg(not(test))]
fn stop(file: &str, reason: &str) -> ! {
    log::error!("{file} cannot be used: {reason}");
    std::process::exit(1)
}

pub static SETTINGS: LazyLock<Settings> = LazyLock::new(load);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_can_be_left_out() {
        let settings: Settings =
            serde_json::from_str("{\"sharedPins\": null, \"of a newer module\": 1}").unwrap();
        assert_eq!(
            (
                settings.configuration.as_str(),
                settings.pins.as_str(),
                settings.sandbox
            ),
            ("default", "nixbox/versions.json", false)
        );
        assert!(settings.system.is_none() && settings.persist_root.is_none());
    }
}
