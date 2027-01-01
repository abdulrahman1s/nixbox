use serde_json::json;

use super::Source;
use super::github::{fetch_release_notes, latest_tag, release_page, tags_between};
use crate::structures::{App, Download, Notes, Release};
use crate::utils::platform::{AARCH64, SYSTEM, X86_64, node_name};
use crate::utils::{Error, Result, http, json as js, sri_from_hex};

const SERVER: &str = "https://downloads.claude.ai/claude-code-releases";

/// Announced on GitHub, published with checksums on Anthropic's server.
pub struct ClaudeCode;

impl Source for ClaudeCode {
    fn latest(&self, app: &App) -> Result<String> {
        latest_tag(app)
    }

    fn resolve(&self, app: &App, version: &str) -> Result<Release> {
        let manifest = http::get_json(&format!("{SERVER}/{version}/manifest.zst.json"))?;
        if js::text(&manifest, "version") != version {
            return Err(Error::new(
                "the Claude release and its official manifest disagree",
            ));
        }
        let platform = |system| &manifest["platforms"][node_name(system)];
        let checksum = |system| js::text(platform(system), "checksum");
        Ok(Release {
            pin: json!({
                "version": version,
                "sha256": checksum(X86_64),
                "hashes": {AARCH64: sri_from_hex(checksum(AARCH64))?},
            }),
            downloads: vec![Download {
                url: self.url(app, version)?,
                hash: sri_from_hex(checksum(SYSTEM))?,
                size: platform(SYSTEM)["size"].as_u64(),
            }],
        })
    }

    fn url(&self, _: &App, version: &str) -> Result<String> {
        Ok(format!(
            "{SERVER}/{version}/{}/claude.zst",
            node_name(SYSTEM)
        ))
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
