pub mod chatgpt;
pub mod claude_code;
pub mod github;
pub mod nixpkgs;
pub mod npm;
pub mod page;
pub mod repository;
pub mod vscode;

pub use chatgpt::*;
pub use claude_code::*;
pub use github::*;
pub use nixpkgs::*;
pub use npm::*;
pub use page::*;
pub use repository::*;
pub use vscode::*;

use serde_json::{Value, json};

use crate::structures::{App, Download, Notes, Release};
use crate::utils::{Error, Result};

/// A place where releases are published.
pub trait Source: Sync {
    fn latest(&self, app: &App) -> Result<String>;

    fn resolve(&self, app: &App, version: &str) -> Result<Release>;

    fn url(&self, app: &App, version: &str) -> Result<String>;

    fn notes_url(&self, app: &App, version: &str) -> String;

    fn versions_between(&self, _: &App, _installed: &str, latest: &str) -> Result<Vec<String>> {
        Ok(vec![latest.into()])
    }

    fn fetch_notes(&self, _: &App, _version: &str) -> Result<Option<Notes>> {
        Ok(None)
    }
}

/// A release of one file, with the pins of extra files after its own.
fn pinned(version: &str, extra: Vec<(String, Value)>, download: Download) -> Release {
    let mut pin = json!({"version": version, "hash": download.hash});
    if let Some(pin) = pin.as_object_mut() {
        pin.extend(extra);
    }
    Release {
        pin,
        downloads: vec![download],
    }
}

fn newest_or<'a>(
    versions: impl IntoIterator<Item = &'a str>,
    message: impl FnOnce() -> String,
) -> Result<String> {
    crate::utils::newest(versions)
        .map(str::to_owned)
        .ok_or_else(|| Error::new(message()))
}
