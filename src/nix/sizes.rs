//! How much space each installed app takes, and which dependencies it brings.
//!
//! Packages share dependencies, so "the size of an app" has two honest answers:
//! everything it needs, or only what nothing else needs. Both come from the
//! graph of store paths. Under any package, each dependency is placed below the
//! one package that every route to it passes through (its dominator), so every
//! dependency appears once and the parts add up to the whole.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use serde::Deserialize;

use crate::structures::{PackageNode, PartKind, SizePart, split_name};
use crate::utils::{last_chars, process, resolve};

pub const SYSTEM: &str = "/run/current-system";

/// Bytes and references of store paths.
pub type PathInfo = BTreeMap<String, (u64, Vec<String>)>;

/// The graph of installed packages.
#[derive(Debug, Default)]
pub struct Sizes {
    pub nodes: Vec<PackageNode>,
    /// The package that a store path belongs to.
    owner: HashMap<String, usize>,
    users: Vec<Vec<usize>>,
    apps: Vec<usize>,
}

impl Sizes {
    /// `apps`: the store paths of each app.
    pub fn new(info: &PathInfo, apps: &[Vec<String>]) -> Self {
        let mut sizes = Self::default();
        let node = |path: &str, app| {
            let (name, version) = split_name(path);
            PackageNode {
                id: path.into(),
                name,
                version,
                own: 0,
                uses: Vec::new(),
                app,
            }
        };
        // One app can be installed as several outputs, such as its manual.
        for paths in apps {
            let Some(main) = paths.iter().min_by_key(|path| (path.len(), *path)) else {
                continue;
            };
            sizes
                .owner
                .extend(paths.iter().map(|path| (path.clone(), sizes.nodes.len())));
            sizes.apps.push(sizes.nodes.len());
            sizes.nodes.push(node(main, true));
        }
        for (path, (size, _)) in info {
            let place = *sizes.owner.entry(path.clone()).or_insert_with(|| {
                sizes.nodes.push(node(path, false));
                sizes.nodes.len() - 1
            });
            sizes.nodes[place].own += size;
        }
        let mut seen = HashSet::new();
        sizes.users = vec![Vec::new(); sizes.nodes.len()];
        for (path, (_, uses)) in info {
            let user = sizes.owner[path];
            for used in uses
                .iter()
                .filter_map(|used| sizes.owner.get(used).copied())
            {
                if used != user && seen.insert((user, used)) {
                    sizes.nodes[user].uses.push(used);
                    sizes.users[used].push(user);
                }
            }
        }
        sizes
    }

    pub fn find(&self, path: &str) -> Option<usize> {
        self.owner.get(path).copied()
    }

    /// Bytes of a package with everything it needs.
    pub fn full(&self, place: usize) -> u64 {
        reach(&[place], |at| &self.nodes[at].uses)
            .into_iter()
            .map(|found| self.nodes[found].own)
            .sum()
    }

    /// The apps that need a package, directly or not.
    pub fn used_by(&self, place: usize) -> Vec<&PackageNode> {
        let mut found: Vec<&PackageNode> = reach(&[place], |at| &self.users[at])
            .into_iter()
            .filter(|at| *at != place)
            .map(|at| &self.nodes[at])
            .filter(|node| node.app)
            .collect();
        found.sort_by_cached_key(|node| (node.name.to_lowercase(), node.id.clone()));
        found
    }

    fn part(&self, place: usize) -> SizePart {
        let node = &self.nodes[place];
        SizePart {
            is: PartKind::Package(place),
            name: node.name.clone(),
            version: node.version.clone(),
            own: node.own,
            size: 0,
            parts: Vec::new(),
        }
    }

    /// One package, holding all it needs.
    pub fn tree(&self, place: usize) -> SizePart {
        self.build(self.part(place), &self.nodes[place].uses)
    }

    /// One app: what only it needs, `part` of the overview, and in one group
    /// what other apps need too.
    pub fn inside(&self, part: &SizePart) -> SizePart {
        fn below(part: &SizePart, found: &mut Vec<usize>) {
            found.extend(part.package());
            for part in &part.parts {
                below(part, found);
            }
        }
        let mut own = Vec::new();
        below(part, &mut own);
        let there: HashSet<usize> = own.iter().copied().collect();
        let mut seen = HashSet::new();
        let outside: Vec<usize> = own
            .iter()
            .flat_map(|place| &self.nodes[*place].uses)
            .copied()
            .filter(|used| !there.contains(used) && seen.insert(*used))
            .collect();
        let mut root = SizePart {
            size: part.package().map_or(part.size, |place| self.full(place)),
            ..part.clone()
        };
        if !outside.is_empty() {
            root.parts.push(Arc::new(self.build(
                SizePart::group(PartKind::Shared, "Shared with other apps"),
                &outside,
            )));
            root.sort();
        }
        root
    }

    /// The whole system: apps, what they share, and NixOS.
    pub fn overview(&self, system: &str) -> SizePart {
        let system = self.find(system);
        let mut root = self.build(
            SizePart::group(PartKind::System, "This system"),
            &self.apps.iter().copied().chain(system).collect::<Vec<_>>(),
        );
        let needed = reach(&self.apps, |at| &self.nodes[at].uses);
        let mut shared = SizePart::group(PartKind::Shared, "Shared by several apps");
        for part in std::mem::take(&mut root.parts) {
            match part.package() {
                place if place.is_some() && place == system => {
                    root.parts.push(Arc::new(SizePart {
                        is: PartKind::NixOs,
                        name: "NixOS itself".into(),
                        version: String::new(),
                        ..(*part).clone()
                    }))
                }
                Some(place) if needed.contains(&place) && !self.nodes[place].app => {
                    shared.size += part.size;
                    shared.parts.push(part);
                }
                _ => root.parts.push(part),
            }
        }
        if !shared.parts.is_empty() {
            root.parts.push(Arc::new(shared));
        }
        root.sort();
        root
    }

    /// Dominator tree below a part that uses these packages (Cooper, Harvey and
    /// Kennedy).
    fn build(&self, top: SizePart, uses: &[usize]) -> SizePart {
        // A group gets a place of its own after all packages.
        let root = top.package().unwrap_or(self.nodes.len());
        let follow = |at: usize| {
            if at == root {
                uses
            } else {
                &self.nodes[at].uses
            }
        };
        let mut order = Vec::new();
        let mut seen = vec![false; self.nodes.len() + 1];
        seen[root] = true;
        let mut stack = vec![(root, uses.iter())];
        while let Some((at, rest)) = stack.last_mut() {
            if let Some(used) = rest.find(|used| !seen[**used]) {
                seen[*used] = true;
                stack.push((*used, follow(*used).iter()));
            } else {
                order.push(*at);
                stack.pop();
            }
        }
        const NONE: usize = usize::MAX;
        let mut rank = vec![NONE; self.nodes.len() + 1];
        for (number, at) in order.iter().enumerate() {
            rank[*at] = number;
        }
        // From here on, packages go by their rank.
        let mut before: Vec<Vec<usize>> = vec![Vec::new(); order.len()];
        for (number, at) in order.iter().enumerate() {
            for used in follow(*at) {
                before[rank[*used]].push(number);
            }
        }
        let last = order.len() - 1; // the root
        let mut above = vec![NONE; order.len()];
        above[last] = last;
        let mut changed = true;
        while changed {
            changed = false;
            for at in (0..last).rev() {
                let mut new = NONE;
                for user in before[at]
                    .iter()
                    .copied()
                    .filter(|user| above[*user] != NONE)
                {
                    let mut user = user;
                    if new == NONE {
                        new = user;
                    }
                    while new != user {
                        while new < user {
                            new = above[new];
                        }
                        while user < new {
                            user = above[user];
                        }
                    }
                }
                if above[at] != new {
                    (above[at], changed) = (new, true);
                }
            }
        }
        let mut parts: Vec<SizePart> = order[..last].iter().map(|at| self.part(*at)).collect();
        parts.push(top);
        // Everything below a package comes before it.
        for at in 0..last {
            let mut part = std::mem::replace(&mut parts[at], SizePart::group(PartKind::System, ""));
            part.size += part.own;
            part.sort();
            let user = &mut parts[above[at]];
            user.size += part.size;
            user.parts.push(Arc::new(part));
        }
        let mut top = parts.swap_remove(last);
        top.size += top.own;
        top.sort();
        top
    }
}

fn reach<'a>(start: &[usize], follow: impl Fn(usize) -> &'a [usize]) -> HashSet<usize> {
    let (mut seen, mut stack): (HashSet<usize>, Vec<usize>) =
        (start.iter().copied().collect(), start.to_vec());
    while let Some(at) = stack.pop() {
        for used in follow(at) {
            if seen.insert(*used) {
                stack.push(*used);
            }
        }
    }
    seen
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PathEntry {
    nar_size: u64,
    references: Vec<String>,
    deriver: Option<String>,
}

/// The packages of a system, and its store path.
pub fn fetch(system: &Path) -> Result<(Sizes, String), String> {
    let system = resolve(system);
    let mut command = Command::new("nix");
    command
        .args([
            "path-info",
            "--extra-experimental-features",
            "nix-command",
            "--json",
            "--json-format",
            "1",
            "--recursive",
        ])
        .arg(&system);
    let done =
        process::run(&mut command).map_err(|error| format!("Nix could not be started: {error}"))?;
    if !done.success() {
        let reason = done.err.trim();
        return Err(if reason.is_empty() {
            "Nix could not list the installed packages".into()
        } else {
            last_chars(reason, 1500).into()
        });
    }
    let listed: BTreeMap<String, PathEntry> = serde_json::from_str(&done.out)
        .map_err(|error| format!("Nix's list of packages cannot be read: {error}"))?;
    // `environment.systemPackages` and each user's `packages`.
    let users = std::fs::read_dir(system.join("etc/profiles/per-user"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path());
    let mut apps: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut seen = HashSet::new();
    for profile in users
        .chain([system.join("sw")])
        .map(|profile| resolve(&profile).to_string_lossy().into_owned())
    {
        for path in listed
            .get(&profile)
            .into_iter()
            .flat_map(|about| &about.references)
            .filter(|path| **path != profile)
        {
            if let Some(about) = listed.get(path).filter(|_| seen.insert(path)) {
                apps.entry(about.deriver.as_deref().unwrap_or(path))
                    .or_default()
                    .push(path.clone());
            }
        }
    }
    let apps: Vec<Vec<String>> = apps.into_values().collect();
    let info: PathInfo = listed
        .into_iter()
        .map(|(path, about)| (path, (about.nar_size, about.references)))
        .collect();
    Ok((
        Sizes::new(&info, &apps),
        system.to_string_lossy().into_owned(),
    ))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn path(name: &str) -> String {
        format!("/nix/store/{}-{name}", "a".repeat(32))
    }

    pub fn graph(info: &[(&str, u64, &[&str])], apps: &[&[&str]]) -> Sizes {
        let paths = |names: &[&str]| names.iter().map(|name| path(name)).collect::<Vec<_>>();
        Sizes::new(
            &info
                .iter()
                .map(|(name, size, uses)| (path(name), (*size, paths(uses))))
                .collect(),
            &apps.iter().map(|names| paths(names)).collect::<Vec<_>>(),
        )
    }

    /// Two apps share a library that needs libc; one app has its own data.
    fn two_apps() -> Sizes {
        graph(
            &[
                (
                    "nixos-system-1",
                    1,
                    &["one-1.0", "one-1.0-man", "two-2.0", "unit"],
                ),
                ("one-1.0", 10, &["one-1.0", "lib-3", "data-5"]),
                ("one-1.0-man", 2, &[]),
                ("two-2.0", 20, &["lib-3"]),
                ("lib-3", 100, &["libc-4"]),
                ("libc-4", 1000, &["libc-4"]),
                ("data-5", 5, &[]),
                ("unit", 3, &["libc-4"]),
            ],
            &[&["one-1.0", "one-1.0-man"], &["two-2.0"]],
        )
    }

    fn names(part: &SizePart) -> Vec<(&str, u64)> {
        part.parts
            .iter()
            .map(|part| (part.name.as_str(), part.size))
            .collect()
    }

    #[test]
    fn names_of_packages() {
        for (name, wanted) in [
            ("python3-3.14.10", ("python3", "3.14.10")),
            ("ffmpeg-9.0.2-lib", ("ffmpeg (lib)", "9.0.2")),
            ("gtk+3-3.24.52", ("gtk+3", "3.24.52")),
            ("brave-sandboxed", ("brave", "")),
            (
                "app-0-unstable-2026-01-02",
                ("app", "0-unstable-2026-01-02"),
            ),
            ("unit", ("unit", "")),
        ] {
            assert_eq!(split_name(&path(name)), (wanted.0.into(), wanted.1.into()));
        }
        assert_eq!(split_name("short"), (String::new(), String::new()));
    }

    #[test]
    fn full_sizes_and_users() {
        let data = two_apps();
        let at = |name| data.find(&path(name)).unwrap();
        assert_eq!(
            (data.full(at("one-1.0")), data.full(at("two-2.0"))),
            (1117, 1120)
        );
        let users = |name| {
            data.used_by(at(name))
                .iter()
                .map(|node| node.name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            (users("libc-4"), users("data-5")),
            (vec!["one", "two"], vec!["one"])
        );
    }

    #[test]
    fn the_overview_adds_up() {
        let data = two_apps();
        let top = data.overview(&path("nixos-system-1"));
        assert_eq!(
            top.size,
            data.nodes.iter().map(|node| node.own).sum::<u64>()
        );
        assert_eq!(
            names(&top),
            [
                ("Shared by several apps", 1100),
                ("two", 20),
                ("one", 17),
                ("NixOS itself", 4)
            ]
        );
        // libc is also used by NixOS, so it is not below lib.
        assert_eq!(names(&top.parts[0]), [("libc", 1000), ("lib", 100)]);
    }

    #[test]
    fn inside_a_package() {
        let data = two_apps();
        let one = data.find(&path("one-1.0")).unwrap();
        let top = data.tree(one);
        assert_eq!(top.size, data.full(one));
        assert_eq!(
            (names(&top), names(&top.parts[0])),
            (vec![("lib", 1100), ("data", 5)], vec![("libc", 1000)])
        );
    }

    #[test]
    fn an_apps_own_part_and_what_it_shares() {
        let data = two_apps();
        let one = data.find(&path("one-1.0")).unwrap();
        let overview = data.overview(&path("nixos-system-1"));
        let top = data.inside(
            overview
                .parts
                .iter()
                .find(|part| part.is == PartKind::Package(one))
                .unwrap(),
        );
        assert_eq!(
            (top.size, top.size),
            (
                data.full(one),
                top.own + top.parts.iter().map(|part| part.size).sum::<u64>()
            )
        );
        assert_eq!(
            (names(&top), names(&top.parts[0])),
            (
                vec![("Shared with other apps", 1100), ("data", 5)],
                vec![("lib", 1100)]
            )
        );
    }

    #[test]
    fn a_cycle_ends() {
        let data = graph(
            &[
                ("a-1", 1, &["b-1"]),
                ("b-1", 2, &["c-1"]),
                ("c-1", 4, &["b-1"]),
            ],
            &[&["a-1"]],
        );
        assert_eq!(data.tree(data.find(&path("a-1")).unwrap()).size, 7);
    }
}
