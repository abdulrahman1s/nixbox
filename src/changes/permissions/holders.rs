use std::sync::Arc;

use crate::config::registry;
use crate::structures::{App, Grants, Permission, all_permissions};

/// A permission, and the apps that have it.
pub type Holders = (Permission, Vec<Arc<App>>);

/// Each permission with the apps that have it, and the apps without a sandbox.
pub fn find_holders() -> (Vec<Holders>, Vec<Arc<App>>) {
    find_among(registry::apps())
}

fn find_among(mut apps: Vec<Arc<App>>) -> (Vec<Holders>, Vec<Arc<App>>) {
    apps.retain(|app| app.added && !app.indirect);
    apps.sort_by_key(|app| app.name.to_lowercase());
    let (sandboxed, free): (Vec<_>, Vec<_>) = apps.into_iter().partition(|app| app.sandboxed);
    let grants: Vec<Grants> = sandboxed.iter().map(|app| (&app.info).into()).collect();

    // The ones that only a single app.json names come last.
    let mut known = all_permissions(&Grants::default());
    for permission in grants.iter().flat_map(all_permissions) {
        if !known.contains(&permission) {
            known.push(permission);
        }
    }
    let holders = |permission: Permission| {
        let apps: Vec<Arc<App>> = sandboxed
            .iter()
            .zip(&grants)
            .filter(|(_, grants)| grants.has(&permission))
            .map(|(app, _)| app.clone())
            .collect();
        (!apps.is_empty()).then_some((permission, apps))
    };
    (known.into_iter().filter_map(holders).collect(), free)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn who_has_what() {
        let app = |id: &str, more: Value| {
            let mut info = json!({"name": id, "summary": "s", "kind": "gui", "command": id,
                "icon": "", "type": "nixpkgs", "presets": ["wayland", "secrets", "odd"],
                "folders": ["Downloads"]});
            for (name, value) in more.as_object().unwrap() {
                info[name] = value.clone();
            }
            Arc::new(App::from_added(id, &info).unwrap())
        };
        let (having, free) = find_among(vec![
            app("tool", json!({})),
            app("cli", json!({"kind": "cli", "presets": [], "folders": []})),
            app("part", json!({"install": false})),
        ]);
        let names: Vec<&str> = having.iter().map(|(one, _)| one.name.as_str()).collect();
        assert_eq!(names, ["secrets", "Downloads", "wayland", "odd"]);
        assert!(having.iter().all(|(_, apps)| apps.len() == 1));
        assert_eq!((free.len(), free[0].id.as_str()), (1, "cli"));
    }
}
