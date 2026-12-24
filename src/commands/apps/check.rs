use crate::changes::apps::check;
use crate::config::paths;
use crate::structures::AppStatus;
use crate::utils::{Result, human_size};

fn describe(status: &AppStatus) -> String {
    let installed = &status.installed;
    if status.app.unpinned() {
        return format!("{installed}  from nixpkgs");
    }
    if let Some(error) = status.error.as_ref().filter(|error| !error.is_empty()) {
        return format!("{installed}  ({error})");
    }
    let Some(latest) = status.latest.as_ref().filter(|_| status.outdated()) else {
        return format!("{installed}  up to date");
    };
    let size = human_size(status.size.unwrap_or(0));
    if size.is_empty() {
        format!("{installed} -> {latest}")
    } else {
        format!("{installed} -> {latest}  ({size})")
    }
}

/// The apps with the ones that have an update first.
fn format_statuses(statuses: Vec<AppStatus>) -> String {
    let ids = statuses.iter().map(|status| status.app.id.chars().count());
    let width = ids.max().unwrap_or(0);
    let (outdated, others): (Vec<_>, Vec<_>) = statuses.into_iter().partition(AppStatus::outdated);
    let first = outdated.first().map(|status| status.app.id.clone());
    let mut groups = check::group_by_category(&others);
    if !outdated.is_empty() {
        groups.insert(0, ("Available", outdated));
    }
    let mut parts: Vec<String> = groups
        .iter()
        .map(|(title, group)| {
            let lines = group
                .iter()
                .map(|status| format!("\n{:<width$}  {}", status.app.id, describe(status)));
            format!("{title}{}", lines.collect::<String>())
        })
        .collect();
    if let Some(id) = first {
        parts.push(format!("Update one with: nixbox update {id}"));
    }
    parts.join("\n\n")
}

pub fn run() -> Result<()> {
    let statuses = check::fetch(&paths::repo_path(), true)?;
    check::save(&paths::state_path(), &statuses);
    let text = format_statuses(statuses);
    if !text.is_empty() {
        println!("{text}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::structures::App;

    #[test]
    fn updates_come_first() {
        let app = |id: &str, more: serde_json::Value| {
            let mut info = json!({"name": id, "summary": "", "icon": "", "command": id});
            info.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            AppStatus::new(Arc::new(App::from_added(id, &info).unwrap()), "1.0")
        };
        let mut newer = app("abc", json!({"category": "System"}));
        (newer.latest, newer.size) = (Some("2.0".into()), Some(1500));
        let mut silent = app("b", json!({"category": "System"}));
        silent.error = Some("no answer".into());
        let system = app("tool", json!({"type": "nixpkgs"}));
        assert_eq!(
            format_statuses(vec![newer, silent, system]),
            "Available\nabc   1.0 -> 2.0  (2 kB)\n\nSystem\nb     1.0  (no answer)\n\nOther\ntool  1.0  from nixpkgs\n\nUpdate one with: nixbox update abc"
        );
        assert_eq!(format_statuses(Vec::new()), "");
    }
}
