use fancy_regex::Regex;

use super::{Source, newest_or, pinned};
use crate::nix::prefetch_hash;
use crate::structures::{App, Download, Release};
use crate::utils::{
    Error, Result, captures, fill_template, find_all, group, http, regex, sri_from_hex,
};

pub struct Page;

impl Source for Page {
    fn latest(&self, app: &App) -> Result<String> {
        let files = fetch_files(app)?;
        newest_or(files.iter().map(|(version, _)| version.as_str()), || {
            format!("{} has no matching file", app.page)
        })
    }

    fn resolve(&self, app: &App, version: &str) -> Result<Release> {
        let url = self.url(app, version)?;
        let file = fetch_files(app)?
            .into_iter()
            .rfind(|(other, _)| other == version);
        let hash = match file.and_then(|(_, digest)| digest) {
            Some(digest) => sri_from_hex(&digest)?,
            None => prefetch_hash(&url, false)?,
        };
        Ok(pinned(
            version,
            Vec::new(),
            Download {
                url,
                hash,
                size: None,
            },
        ))
    }

    fn url(&self, app: &App, version: &str) -> Result<String> {
        Ok(app.page.clone() + &fill_template(&app.asset, version))
    }

    fn notes_url(&self, app: &App, _: &str) -> String {
        app.page.clone()
    }
}

/// Versions, with the SHA-256 of their file in hexadecimal where it is given.
type Files = Vec<(String, Option<String>)>;

fn fetch_files(app: &App) -> Result<Files> {
    parse_links(app, &String::from_utf8_lossy(&http::get(&app.page)?))
}

fn parse_links(app: &App, page: &str) -> Result<Files> {
    let name =
        fancy_regex::escape(&app.asset).replace(r"\{v\}", &format!("(?<version>{})", app.pattern));
    let file = Regex::new(&format!(
        r"\A(?:[^#]*/)?{name}(?:#sha256=(?<digest>[0-9a-f]{{64}}))?\z"
    ))
    .map_err(|error| Error::new(format!("the pattern of {} is wrong: {error}", app.name)))?;

    let files = find_all(regex!(r#"href=["']([^"']+)["']"#), page).filter_map(|link| {
        let found = captures(&file, group(&link, 1))?;
        let digest = found
            .name("digest")
            .map(|digest| digest.as_str().to_owned());
        Some((found.name("version")?.as_str().to_owned(), digest))
    });
    Ok(files.collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::structures::app::tests::tool;
    use crate::utils::newest;

    #[test]
    fn links_of_a_page() {
        let app = tool(json!({
            "type": "page", "page": "https://example.org/x/", "asset": "tool-{v}.whl",
        }));
        let (old, new) = ("0".repeat(64), "1".repeat(64));
        let page = format!(
            "<a href=\"tool-1.9.whl#sha256={old}\">1</a>\
             <a href=\"/x/tool-1.10.whl#sha256={new}\">2</a>\
             <a href=\"tool-2.0.tar.gz\">3</a>"
        );
        let files = parse_links(&app, &page).unwrap();
        assert_eq!(
            files,
            [("1.9".into(), Some(old)), ("1.10".into(), Some(new))]
        );
        let versions = files.iter().map(|(version, _)| version.as_str());
        assert_eq!(newest(versions), Some("1.10"));
        assert_eq!(
            app.url("1.10").unwrap(),
            "https://example.org/x/tool-1.10.whl"
        );
    }
}
