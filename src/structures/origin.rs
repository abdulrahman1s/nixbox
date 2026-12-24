use crate::utils::join_some;

#[derive(Debug, Clone, PartialEq)]
pub struct Origin {
    pub name: String,
    pub version: String,
    /// The installed version, "" when it has none, None for a new package.
    pub before: Option<String>,
    /// Is an app itself.
    pub app: bool,
    /// Names of the apps that need it.
    pub apps: Vec<String>,
    /// Belongs to NixOS itself; with no apps either, nothing is known.
    pub nixos: bool,
}

/// Lines for people: which version, and for what.
pub fn describe_origin(origin: &Origin) -> Vec<String> {
    let (version, mut lines) = (&origin.version, Vec::new());
    match origin.before.as_deref() {
        None if version.is_empty() => lines.push("New".into()),
        None => lines.push(format!("{version} · new")),
        Some(_) if version.is_empty() => (),
        Some(before) if before == version => {
            lines.push(format!("{version}, built again with newer parts"))
        }
        Some("") => lines.push(version.clone()),
        Some(before) => lines.push(format!("{before} → {version}")),
    }
    lines.push(match &origin.apps[..] {
        [] if origin.app => "One of your apps".into(),
        apps if origin.app => format!("One of your apps, also used by {}", join_some(apps, 4)),
        [app] => format!("Belongs to {app}"),
        [] if origin.nixos => "Part of NixOS itself".into(),
        [] => "Only used while building, or by nothing you had before".into(),
        apps => format!("Used by {}", join_some(apps, 4)),
    });
    lines
}
