use std::collections::BTreeMap;
use std::io::Read;

use super::{Source, pinned};
use crate::structures::{App, Download, Release};
use crate::utils::{Error, Result, find_all, group, http, regex, sri_from_hex};

const SERVER: &str = "https://persistent.oaistatic.com/codex-app-prod/linux/deb";

/// A Debian repository; its index holds the version and the checksum.
pub struct Chatgpt;

impl Source for Chatgpt {
    fn latest(&self, _: &App) -> Result<String> {
        Ok(fetch_package()?["Version"].clone())
    }

    fn resolve(&self, app: &App, version: &str) -> Result<Release> {
        let package = fetch_package()?;
        if package["Version"] != version {
            return Err(Error::new(
                "ChatGPT was updated again during the check; try again",
            ));
        }
        let size = package.get("Size").and_then(|size| size.parse().ok());
        let digest = package.get("SHA256").map_or("", String::as_str);
        Ok(pinned(
            version,
            Vec::new(),
            Download {
                url: self.url(app, version)?,
                hash: sri_from_hex(digest)?,
                size: size.filter(|size| *size > 0),
            },
        ))
    }

    fn url(&self, _: &App, version: &str) -> Result<String> {
        Ok(format!("{SERVER}/{}", file_name(version)))
    }

    fn notes_url(&self, _: &App, _: &str) -> String {
        "https://chatgpt.com/download".into()
    }
}

fn file_name(version: &str) -> String {
    format!("pool/main/c/chatgpt/chatgpt_{version}_amd64.deb")
}

fn fetch_package() -> Result<BTreeMap<String, String>> {
    let packed = http::get(&format!(
        "{SERVER}/dists/stable/main/binary-amd64/Packages.gz"
    ))?;
    let mut index = String::new();
    let read = flate2::read::MultiGzDecoder::new(&packed[..]).read_to_string(&mut index);
    let package = read.ok().and_then(|_| parse_index(&index));
    package.ok_or_else(|| Error::new("missing or invalid ChatGPT package metadata"))
}

/// The fields of the last package in the index.
fn parse_index(index: &str) -> Option<BTreeMap<String, String>> {
    let package = index
        .split("\n\n")
        .map(|stanza| {
            find_all(regex!(r"(?m)^([\w-]+): (.*)$"), stanza)
                .map(|field| (group(&field, 1).to_owned(), group(&field, 2).to_owned()))
                .collect::<BTreeMap<_, _>>()
        })
        .filter(|fields| fields.get("Package").is_some_and(|name| name == "chatgpt"))
        .last()?;
    let known = package.get("Filename")? == &file_name(package.get("Version")?);
    known.then_some(package)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index() {
        let stanza = |version: &str, file: &str| {
            format!("Package: chatgpt\nVersion: {version}\nFilename: {file}\nSize: 5\n")
        };
        let index = [stanza("1.0", "old"), stanza("1.1", &file_name("1.1"))].join("\n");
        assert_eq!(parse_index(&index).unwrap()["Version"], "1.1");
        assert_eq!(parse_index(&stanza("1.1", "elsewhere.deb")), None);
        assert_eq!(parse_index("Package: other\n"), None);
    }
}
