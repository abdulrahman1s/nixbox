use std::collections::{BTreeSet, HashMap};

use serde::Deserialize;

/// An installed package.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct InstalledPackage {
    /// "system" or a user.
    pub scope: String,
    pub file: String,
    pub path: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct PackageListing {
    pub system: String,
    /// The apps of added-apps, by the package that is installed for each.
    #[serde(default)]
    pub apps: HashMap<String, Option<String>>,
    pub packages: Vec<InstalledPackage>,
}

pub fn plain_name(name: &str) -> &str {
    name.strip_suffix("-sandboxed").unwrap_or(name)
}

/// Names of the packages lost and gained between two listings.
pub fn diff_listings(
    before: &PackageListing,
    after: &PackageListing,
) -> (Vec<String>, Vec<String>) {
    let missing = |from: &PackageListing, other: &PackageListing| {
        let mut there: HashMap<(&str, &str), usize> = HashMap::new();
        for entry in &other.packages {
            *there.entry((&entry.scope, &entry.name)).or_default() += 1;
        }
        let gone = from.packages.iter().filter(|entry| {
            match there.get_mut(&(entry.scope.as_str(), entry.name.as_str())) {
                Some(count) if *count > 0 => {
                    *count -= 1;
                    false
                }
                _ => true,
            }
        });
        gone.map(|entry| plain_name(&entry.name).to_owned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    (missing(before, after), missing(after, before))
}
