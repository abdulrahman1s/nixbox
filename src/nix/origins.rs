//! Which apps the packages of a system update belong to.
//!
//! Nix lists what it will download or build, not why. The installed system
//! knows that for every package it already has, found by name; a package that is
//! new in the update is followed through the new packages that need it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::nix::sizes::Sizes;
use crate::structures::{Origin, split_name};
use crate::utils::is_newer;

/// What Nix calls any unpacked download.
const NAMELESS: &str = "source";

pub struct Origins {
    sizes: Arc<Sizes>,
    /// The installed packages of each name.
    known: HashMap<String, Vec<usize>>,
    users: HashMap<String, Vec<String>>,
    found: HashMap<String, Origin>,
    of_name: HashMap<String, (bool, BTreeSet<String>)>,
}

impl Origins {
    /// `needs`: new store paths and those they need.
    pub fn new(sizes: Arc<Sizes>, needs: &[(String, Vec<String>)]) -> Self {
        let (mut known, mut users): (HashMap<String, Vec<usize>>, HashMap<String, Vec<String>>) =
            Default::default();
        for (place, node) in sizes.nodes.iter().enumerate() {
            known.entry(split_name(&node.id).0).or_default().push(place);
        }
        for (path, uses) in needs {
            for used in uses.iter().filter(|used| *used != path) {
                users.entry(used.clone()).or_default().push(path.clone());
            }
        }
        Self {
            sizes,
            known,
            users,
            found: HashMap::new(),
            of_name: HashMap::new(),
        }
    }

    /// Whether an installed package is an app, and the names of its apps.
    fn installed(&mut self, name: &str) -> (bool, BTreeSet<String>) {
        if let Some(found) = self.of_name.get(name) {
            return found.clone();
        }
        let places = self.known.get(name).cloned().unwrap_or_default();
        let mut apps: BTreeSet<String> = places
            .iter()
            .flat_map(|place| self.sizes.used_by(*place))
            .map(|user| user.name.clone())
            .collect();
        apps.remove(name);
        let found = (
            places.iter().any(|place| self.sizes.nodes[*place].app),
            apps,
        );
        self.of_name.insert(name.into(), found.clone());
        found
    }

    pub fn of(&mut self, path: &str) -> Origin {
        if let Some(found) = self.found.get(path) {
            return found.clone();
        }
        let (name, version) = split_name(path.strip_suffix(".drv").unwrap_or(path));
        let places = self
            .known
            .get(&name)
            .filter(|_| name != NAMELESS)
            .cloned()
            .unwrap_or_default();
        let (app, mut apps) = if places.is_empty() {
            (false, BTreeSet::new())
        } else {
            self.installed(&name)
        };
        let mut nixos = !places.is_empty();
        if places.is_empty() {
            // Up through the new packages, as far as the first known ones.
            let (mut seen, mut stack) = (HashSet::from([path.to_owned()]), vec![path.to_owned()]);
            while let Some(at) = stack.pop() {
                for user in self.users.get(&at).cloned().unwrap_or_default() {
                    if !seen.insert(user.clone()) {
                        continue;
                    }
                    let above = split_name(&user).0;
                    if above != NAMELESS && self.known.contains_key(&above) {
                        nixos = true;
                        let (is_app, more) = self.installed(&above);
                        apps.extend(more);
                        apps.extend(is_app.then_some(above));
                    } else {
                        stack.push(user);
                    }
                }
            }
        }
        let versions: BTreeSet<&str> = places
            .iter()
            .map(|place| self.sizes.nodes[*place].version.as_str())
            .collect();
        let before = if places.is_empty() {
            None
        } else if versions.contains(version.as_str()) {
            Some(version.clone())
        } else {
            // The newest of the older ones.
            let older = versions
                .into_iter()
                .filter(|old| !old.is_empty() && is_newer(&version, old));
            Some(
                older
                    .fold("", |best, old| {
                        if best.is_empty() || is_newer(old, best) {
                            old
                        } else {
                            best
                        }
                    })
                    .to_owned(),
            )
        };
        let mut apps: Vec<String> = apps.into_iter().collect();
        apps.sort_by_cached_key(|name| name.to_lowercase());
        let found = Origin {
            name,
            version,
            before,
            app,
            nixos: nixos && !app && apps.is_empty(),
            apps,
        };
        self.found.insert(path.into(), found.clone());
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nix::sizes::tests::graph;
    use crate::structures::describe_origin;

    fn path(name: &str) -> String {
        format!("/nix/store/{}-{name}", "b".repeat(32))
    }

    fn text(name: &str) -> Vec<String> {
        let sizes = graph(
            &[
                (
                    "nixos-system-1",
                    1,
                    &["one-1.0", "two-2.0", "unit-x.service"],
                ),
                ("one-1.0", 1, &["lib-3.0"]),
                ("two-2.0", 1, &["libc-4"]),
                ("lib-3.0", 1, &["libc-4"]),
                ("libc-4", 1, &[]),
                ("unit-x.service", 1, &[]),
            ],
            &[&["one-1.0"], &["two-2.0"]],
        );
        let needs = [
            (path("one-1.1"), vec![path("fresh-1.0")]),
            (path("fresh-1.0"), vec![path("deep-1.0"), path("fresh-1.0")]),
        ];
        describe_origin(&Origins::new(Arc::new(sizes), &needs).of(&path(name)))
    }

    #[test]
    fn who_needs_it() {
        assert_eq!(text("one-1.1"), ["1.0 → 1.1", "One of your apps"]);
        assert_eq!(
            text("lib-3.0"),
            ["3.0, built again with newer parts", "Belongs to one"]
        );
        assert_eq!(text("libc-5.drv"), ["4 → 5", "Used by one, two"]);
        assert_eq!(text("unit-x.service.drv"), ["Part of NixOS itself"]);
    }

    #[test]
    fn new_packages_are_followed_up() {
        assert_eq!(text("deep-1.0"), ["1.0 · new", "Belongs to one"]);
    }

    #[test]
    fn nothing_is_made_up() {
        assert!(text("other-1.0")[1].starts_with("Only used"));
        assert!(text("source")[1].starts_with("Only used"));
        assert_eq!(text("lib-2.0")[0], "2.0"); // not "3.0 → 2.0"
    }
}
