use serde::{Deserialize, Serialize};
use serde_json::Value;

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

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    /// What goes into the versions file.
    pub pin: Value,
    pub downloads: Vec<Download>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notes {
    pub version: String,
    pub date: String,
    /// Markdown
    pub text: String,
}
