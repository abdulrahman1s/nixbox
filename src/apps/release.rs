//! Asking servers about releases.

use std::process::Command;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::util::http::{Fault, Headers};
use crate::util::text::{end, is, regex};
use crate::util::{http, json as js, process};

/// A release that cannot be found or does not look as expected.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceError {
    pub message: String,
    /// What the server answered, when that is the reason.
    pub status: Option<u16>,
}

impl SourceError {
    pub fn new(message: impl Into<String>) -> Self {
        SourceError { message: message.into(), status: None }
    }
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str(&self.message)
    }
}

impl std::error::Error for SourceError {}

pub(crate) type Result<T> = std::result::Result<T, SourceError>;

pub(crate) fn wrong<T>(message: impl Into<String>) -> Result<T> {
    Err(SourceError::new(message))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Download {
    pub url: String,
    /// SRI
    pub hash: String,
    pub size: Option<u64>,
}

impl Download {
    /// The store name fetchurl gives the file, so a prefetch is reused.
    pub fn name(&self) -> &str {
        self.url.rsplit('/').next().unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notes {
    pub version: String,
    pub date: String,
    /// Markdown
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    /// What goes into the versions file.
    pub pin: Value,
    pub downloads: Vec<Download>,
}

/// What an address answers; `post` is sent to it.
pub fn fetch_with(url: &str, headers: Headers, post: Option<&[u8]>) -> Result<Vec<u8>> {
    http::patiently(|| http::read(url, &headers, post)).map_err(|fault| match fault {
        Fault::Status(403 | 429) if url.contains("api.github.com") => {
            SourceError { message: "GitHub's hourly request limit is used up; try again later".into(), status: Some(403) }
        }
        Fault::Status(code) => SourceError { message: format!("{url} answered {code}"), status: Some(code) },
        Fault::Broken(_) => SourceError::new(format!("cannot reach {}; check your connection", http::host(url))),
    })
}

pub fn fetch(url: &str) -> Result<Vec<u8>> {
    fetch_with(url, Vec::new(), None)
}

pub fn parsed(url: &str, data: &[u8]) -> Result<Value> {
    serde_json::from_slice(data).map_err(|_| SourceError::new(format!("{url} is not valid JSON")))
}

pub fn fetch_json(url: &str) -> Result<Value> {
    parsed(url, &fetch(url)?)
}

/// Download size in bytes, or None. Shown to the user, never relied on.
pub fn remote_size(url: &str) -> Option<u64> {
    http::length(&http::head(url).ok()?).filter(|size| *size > 0)
}

/// A hexadecimal SHA-256 as Nix takes it.
pub fn sri(digest: &str) -> Result<String> {
    if !is(regex!(r"\A[0-9a-f]{64}\z"), digest) {
        return wrong("the release has no valid SHA-256 checksum");
    }
    Ok(format!("sha256-{}", BASE64_STANDARD.encode(from_hex(digest))))
}

pub fn from_hex(digits: &str) -> Vec<u8> {
    (0..digits.len() / 2).filter_map(|place| u8::from_str_radix(digits.get(place * 2..place * 2 + 2)?, 16).ok()).collect()
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `unpack`: as fetchFromGitHub has it, which then finds it in the store.
pub(crate) fn prefetch_hash(url: &str, unpack: bool) -> Result<String> {
    #[cfg(test)]
    if let Some(answer) = tests::prefetched(url, unpack) {
        return answer;
    }
    let mut command = Command::new("nix");
    command.args(["store", "prefetch-file", "--json"]);
    if unpack {
        command.args(["--unpack", "--name", "source"]);
    }
    let done = process::run(command.arg(url)).map_err(|error| SourceError::new(format!("cannot start nix: {error}")))?;
    if !done.worked() {
        return wrong(format!("cannot download {url}: {}", end(done.err.trim(), 300)));
    }
    let found = parsed(url, done.out.as_bytes())?;
    Ok(js::text(&found, "hash").to_owned())
}

#[cfg(test)]
pub mod tests {
    use std::cell::RefCell;

    use super::*;

    thread_local! {
        /// Stands in for downloads of `nix store prefetch-file`.
        pub static PREFETCH: RefCell<Option<fn(&str, bool) -> String>> = const { RefCell::new(None) };
    }

    pub fn prefetched(url: &str, unpack: bool) -> Option<Result<String>> {
        PREFETCH.with_borrow(|answer| answer.map(|answer| Ok(answer(url, unpack))))
    }

    #[test]
    fn checksum_is_required() {
        assert!(sri("").is_err() && sri("xyz").is_err());
        assert_eq!(sri(&"0".repeat(64)).unwrap(), format!("sha256-{}=", "A".repeat(43)));
    }
}
