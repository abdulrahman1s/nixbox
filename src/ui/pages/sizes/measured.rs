use std::collections::HashMap;
use std::sync::Arc;

use crate::nix::sizes::Sizes;
use crate::structures::{PackageNode, PartKind, SizePart};
use crate::ui::pages::colors::{SLOTS, Slot};
use crate::ui::pages::sizes::list::{Row, describe_size};
use crate::utils::{human_size, join_some, unique};

/// Results shown for a search.
const MOST: usize = 300;

/// Colours of a part's direct children, none for groups.
pub(super) fn slots(root: &SizePart) -> Vec<Slot> {
    let mut next = 0..SLOTS;
    let slot = |part: &Arc<SizePart>| part.package().and_then(|_| next.next());
    root.parts.iter().map(slot).collect()
}

fn share(size: u64, whole: u64) -> f64 {
    size as f64 / whole.max(1) as f64
}

/// The installed packages, measured.
pub(super) struct Measured {
    pub data: Sizes,
    /// Its store path.
    pub system: String,
    pub top: Arc<SizePart>,
    /// Where each package is below the top.
    places: HashMap<usize, Arc<SizePart>>,
}

impl Measured {
    pub fn new(data: Sizes, system: String) -> Self {
        let top = Arc::new(data.overview(&system));
        let (mut places, mut stack) = (HashMap::new(), vec![top.clone()]);
        while let Some(part) = stack.pop() {
            stack.extend(part.parts.iter().cloned());
            if let Some(place) = part.package() {
                places.insert(place, part);
            }
        }
        Self {
            data,
            system,
            top,
            places,
        }
    }

    /// Bytes that only a package needs.
    pub fn alone(&self, place: usize) -> Option<u64> {
        self.places.get(&place).map(|part| part.size)
    }

    /// An app shows what only it needs next to one group of what it shares;
    /// any other package shows all it needs.
    pub fn inside(&self, place: usize) -> SizePart {
        match self.places.get(&place) {
            Some(part) if self.data.nodes[place].app => self.data.inside(part),
            _ => self.data.tree(place),
        }
    }

    fn row(&self, part: &Arc<SizePart>, whole: u64, slot: Slot) -> Row {
        Row {
            share: share(part.size, whole),
            full: part.package().map(|place| self.data.full(place)),
            part: part.clone(),
            slot,
            itself: false,
        }
    }

    pub fn rows_below(&self, row: &Row) -> Vec<Row> {
        if row.itself {
            return Vec::new();
        }
        let parts = row.part.parts.iter();
        parts
            .map(|part| self.row(part, row.part.size, row.slot))
            .collect()
    }

    pub fn rows(&self, root: &Arc<SizePart>) -> Vec<Row> {
        let mut rows: Vec<Row> = root
            .parts
            .iter()
            .zip(slots(root))
            .map(|(part, slot)| self.row(part, root.size, slot))
            .collect();
        if root.own > 0 && !rows.is_empty() {
            rows.push(Row {
                part: root.clone(),
                share: share(root.own, root.size),
                slot: None,
                full: None,
                itself: true,
            });
            rows.sort_by_key(|row| std::cmp::Reverse(row.size()));
        }
        rows
    }

    /// Apps first, the largest first.
    pub fn search(&self, query: &str) -> Vec<Row> {
        let nodes = self.data.nodes.iter().enumerate();
        let mut found: Vec<(usize, &PackageNode, u64)> = nodes
            .filter(|(_, node)| node.name.to_lowercase().contains(query))
            .map(|(place, node)| (place, node, self.alone(place).unwrap_or(node.own)))
            .collect();
        found.sort_by_key(|(_, node, size)| (!node.app, std::cmp::Reverse(*size)));
        found.truncate(MOST);
        let part = |(place, node, size): (usize, &PackageNode, u64)| {
            let part = SizePart {
                version: node.version.clone(),
                own: node.own,
                size,
                ..SizePart::group(PartKind::Package(place), &node.name)
            };
            self.row(&Arc::new(part), self.top.size, None)
        };
        found.into_iter().map(part).collect()
    }

    /// The title of an opened part, and what there is to say about it.
    pub fn describe(&self, root: &SizePart) -> (String, String) {
        let place = match root.is {
            PartKind::System => {
                return (
                    format!("{} installed", human_size(root.size)),
                    format!(
                        "{} apps and tools. Size counts what only that app needs; \
                         With shared adds what other apps need too. Click one to look inside.",
                        self.data.nodes.iter().filter(|node| node.app).count()
                    ),
                );
            }
            PartKind::Shared | PartKind::NixOs => {
                let text = if root.is == PartKind::Shared {
                    "Packages that more than one app needs, so removing one app does not free them."
                } else {
                    "The kernel, services and settings, without the apps."
                };
                let title = format!("{}: {}", root.name, human_size(root.size));
                return (title, text.into());
            }
            PartKind::Package(place) => place,
        };
        let (app, only) = (self.data.nodes[place].app, self.alone(place));
        let mut text = match only {
            Some(only) if app => {
                let mut text = format!("{} is only for this app.", describe_size(only));
                let shared = root.size.saturating_sub(only);
                if shared > 1_000_000 {
                    text += &format!(
                        " It also uses {} that other apps or NixOS need too. \
                         That part is on the disk once, so removing this app does not free it.",
                        describe_size(shared)
                    );
                }
                text
            }
            only => {
                let mut text = format!("{} with everything it needs", describe_size(root.size));
                if let Some(only) = only.filter(|only| *only < root.size) {
                    text += &format!(", {} of it only for this package", describe_size(only));
                }
                text + "."
            }
        };
        let users = self.data.used_by(place);
        let users = unique(users.into_iter().map(|user| user.name.clone()));
        text += &match (users.is_empty(), app) {
            (true, true) => " No other app uses it.".into(),
            (true, false) => " NixOS itself uses it.".into(),
            _ => format!(" Used by {}.", join_some(&users, 6)),
        };
        let title = format!("{} {}", root.name, root.version);
        (title.trim().into(), text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nix::sizes::tests::{graph, path};

    fn measured() -> Measured {
        let data = graph(
            &[
                ("nixos-system-1", 1, &["one-1.0", "two-2.0"]),
                ("one-1.0", 10_000_000, &["lib-3", "data-5"]),
                ("two-2.0", 20_000_000, &["lib-3"]),
                ("lib-3", 5_000_000, &[]),
                ("data-5", 4_000_000, &[]),
            ],
            &[&["one-1.0"], &["two-2.0"]],
        );
        Measured::new(data, path("nixos-system-1"))
    }

    #[test]
    fn what_is_said_about_an_app() {
        let found = measured();
        let place = found.data.find(&path("one-1.0")).unwrap();
        let (title, text) = found.describe(&found.inside(place));
        assert_eq!(title, "one 1.0");
        assert_eq!(
            text,
            "14.0 MB is only for this app. It also uses 5.0 MB that other apps or NixOS need too. \
             That part is on the disk once, so removing this app does not free it. No other app uses it."
        );
        let place = found.data.find(&path("lib-3")).unwrap();
        let (_, text) = found.describe(&found.inside(place));
        assert_eq!(text, "5.0 MB with everything it needs. Used by one, two.");
    }

    #[test]
    fn rows_of_a_package_and_of_a_search() {
        let found = measured();
        let place = found.data.find(&path("one-1.0")).unwrap();
        let rows = found.rows(&Arc::new(found.inside(place)));
        let shown: Vec<(bool, u64)> = rows.iter().map(|row| (row.itself, row.size())).collect();
        assert_eq!(
            shown,
            [(true, 10_000_000), (false, 5_000_000), (false, 4_000_000)]
        );
        let names: Vec<String> = found
            .search("o")
            .iter()
            .map(|row| row.part.name.clone())
            .collect();
        assert_eq!(names, ["two", "one", "nixos-system"]);
    }
}
