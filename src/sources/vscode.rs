use serde_json::{Value, json};

use super::{Source, newest_or};
use crate::nix::prefetch_hash;
use crate::structures::{App, Release};
use crate::utils::platform::{SYSTEM, node_name};
use crate::utils::{Result, http, json as js};

const GALLERY: &str = "https://marketplace.visualstudio.com";

pub struct Vscode;

impl Source for Vscode {
    fn latest(&self, app: &App) -> Result<String> {
        // Versions, with their properties.
        let query = json!({
            "filters": [{"criteria": [{"filterType": 7, "value": app.extension}]}],
            "flags": 1 | 16,
        });
        let headers = [
            ("Accept", "application/json;api-version=3.0-preview.1"),
            ("Content-Type", "application/json"),
        ];
        let url = format!("{GALLERY}/_apis/public/gallery/extensionquery");
        let headers = headers.map(|(name, value)| (name.into(), value.into()));
        let answer = http::request(&url, headers.into(), Some(query.to_string().as_bytes()))?;
        newest_version(app, &http::parse_json(&url, &answer)?)
    }

    fn resolve(&self, app: &App, version: &str) -> Result<Release> {
        let hash = prefetch_hash(&self.url(app, version)?, false)?;
        Ok(Release {
            pin: json!({"version": version, "hash": hash}),
            downloads: Vec::new(),
        })
    }

    fn url(&self, app: &App, version: &str) -> Result<String> {
        let (publisher, name) = app
            .extension
            .split_once('.')
            .unwrap_or((&app.extension, ""));
        Ok(format!(
            "{GALLERY}/_apis/public/gallery/publishers/{publisher}/vsextensions/{name}/{version}/vspackage"
        ))
    }

    fn notes_url(&self, app: &App, _: &str) -> String {
        format!("{GALLERY}/items/{}/changelog", app.extension)
    }
}

fn newest_version(app: &App, answer: &Value) -> Result<String> {
    fn list<'a>(value: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> {
        value[name].as_array().into_iter().flatten()
    }
    let prerelease = |version: &Value| {
        list(version, "properties").any(|property| {
            js::text(property, "key").ends_with(".PreRelease")
                && js::text(property, "value") == "true"
        })
    };
    let versions = list(answer, "results")
        .flat_map(|result| list(result, "extensions"))
        .flat_map(|extension| list(extension, "versions"))
        .filter(|version| {
            let platform = version["targetPlatform"].as_str();
            platform.is_none_or(|name| name == node_name(SYSTEM)) && !prerelease(version)
        });
    newest_or(versions.map(|version| js::text(version, "version")), || {
        format!("the marketplace has no {} for Linux", app.extension)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structures::app::tests::tool;

    #[test]
    fn newest_for_linux() {
        let app = tool(json!({"type": "vscode", "extension": "me.tool"}));
        let answer = |versions: Value| json!({"results": [{"extensions": [versions]}]});
        let versions = json!({"versions": [
            {"version": "3.0", "properties": [
                {"key": "Microsoft.VisualStudio.Code.PreRelease", "value": "true"},
            ]},
            {"version": "2.1", "targetPlatform": "win32-x64"},
            {"version": "2.0", "targetPlatform": node_name(SYSTEM)},
            {"version": "1.0"},
        ]});
        assert_eq!(newest_version(&app, &answer(versions)).unwrap(), "2.0");
        assert!(newest_version(&app, &answer(json!({}))).is_err());
    }
}
