use std::sync::Arc;

use crate::utils::{captures, group, regex};

#[derive(Debug, Clone)]
pub struct PackageNode {
    /// Its store path.
    pub id: String,
    pub name: String,
    pub version: String,
    /// Bytes of the package's own files.
    pub own: u64,
    pub uses: Vec<usize>,
    pub app: bool,
}

/// What a place in the picture is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PartKind {
    Package(usize),
    System,
    Shared,
    NixOs,
}

/// A place in the picture: a package with what belongs only below it.
#[derive(Debug, Clone, PartialEq)]
pub struct SizePart {
    pub is: PartKind,
    pub name: String,
    pub version: String,
    pub own: u64,
    pub size: u64,
    /// Largest first.
    pub parts: Vec<Arc<Self>>,
}

impl SizePart {
    pub fn group(is: PartKind, name: &str) -> Self {
        Self {
            is,
            name: name.into(),
            version: String::new(),
            own: 0,
            size: 0,
            parts: Vec::new(),
        }
    }

    pub fn sort(&mut self) {
        self.parts
            .sort_by(|one, other| (other.size, &one.name).cmp(&(one.size, &other.name)));
    }

    /// The package, unless it is a group.
    pub fn package(&self) -> Option<usize> {
        if let PartKind::Package(place) = self.is {
            Some(place)
        } else {
            None
        }
    }
}

/// Name and version of a store path.
pub fn split_name(path: &str) -> (String, String) {
    let text = path
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .get(33..)
        .unwrap_or_default();
    let pattern = regex!(
        r"\A(.+?)-(v?\d[^-]*(?:-(?!(?:bin|dev|lib|out|man|doc|info|devdoc|data|static|dist|py)$)[^-]+)*)(?:-(bin|dev|lib|out|man|doc|info|devdoc|data|static|dist|py))?\z"
    );
    let plain = |name: &str| name.strip_suffix("-sandboxed").unwrap_or(name).to_owned();
    let Some(found) = captures(pattern, text) else {
        return (plain(text), String::new());
    };
    let (name, version, output) = (
        plain(group(&found, 1)),
        group(&found, 2).to_owned(),
        group(&found, 3),
    );
    (
        if output.is_empty() || output == "out" {
            name
        } else {
            format!("{name} ({output})")
        },
        version,
    )
}
