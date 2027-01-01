use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::utils::platform::SYSTEM;
use crate::utils::{collapse_whitespace, json as js};

/// A package that nixpkgs offers. It is saved as a list, in this order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "Fields", into = "Fields")]
pub struct CatalogPackage {
    pub attribute: String,
    pub name: String,
    pub version: String,
    pub summary: String,
    pub homepage: String,
    pub free: bool,
    pub command: String,
}

type Fields = (String, String, String, String, String, bool, String);

impl From<Fields> for CatalogPackage {
    fn from((attribute, name, version, summary, homepage, free, command): Fields) -> Self {
        Self {
            attribute,
            name,
            version,
            summary,
            homepage,
            free,
            command,
        }
    }
}

impl From<CatalogPackage> for Fields {
    fn from(package: CatalogPackage) -> Self {
        (
            package.attribute,
            package.name,
            package.version,
            package.summary,
            package.homepage,
            package.free,
            package.command,
        )
    }
}

/// Programs, not the libraries of a language: those have a set of their own.
fn is_wanted(attribute: &str) -> bool {
    !attribute.contains('.') || attribute.starts_with("kdePackages.")
}

/// Whether something of the license's metadata says that it is not free.
fn is_free(license: &Value) -> bool {
    let list = license.get("licenses").unwrap_or(license);
    let free = |license: &Value| js::flag(license, "free", true);
    list.as_array()
        .map_or_else(|| free(list), |all| all.iter().all(free))
}

impl CatalogPackage {
    /// From an entry of the published list. None for one that is broken, for
    /// another system, or no program.
    pub fn from_listed(attribute: &str, value: &Value) -> Option<Self> {
        let meta = &value["meta"];
        if !is_wanted(attribute)
            || js::flag(meta, "broken", false)
            || js::flag(meta, "insecure", false)
        {
            return None;
        }
        if let Some(platforms) = meta["platforms"].as_array()
            && !platforms.iter().any(|platform| platform == SYSTEM)
        {
            return None;
        }

        let homepage = match &meta["homepage"] {
            Value::Array(pages) => pages.first().and_then(Value::as_str),
            page => page.as_str(),
        };
        let name = Some(js::text(value, "pname")).filter(|name| !name.is_empty());
        Some(Self {
            attribute: attribute.into(),
            name: name.unwrap_or(attribute).into(),
            version: js::text(value, "version").into(),
            summary: collapse_whitespace(js::text(meta, "description")),
            homepage: homepage.unwrap_or_default().into(),
            free: is_free(&meta["license"]),
            command: js::text(meta, "mainProgram").into(),
        })
    }

    /// The last part of its attribute.
    pub fn short_name(&self) -> &str {
        self.attribute.rsplit('.').next().unwrap_or_default()
    }
}
