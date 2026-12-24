//! Let an assistant suggest what an app should be allowed and what not.
//!
//! It only answers with names and reasons. Nothing changes here: the
//! suggestions become switches or options that the user looks at before saving.

use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::changes::apps::writer::object_schema;
use crate::changes::changer::Changer;
use crate::changes::updater::Updater;
use crate::config::registry;
use crate::structures::{
    App, AssistantChoice, Event, Grants, Permission, Suggestion, all_permissions,
};
use crate::utils::{Error, Result, collapse_whitespace, first_chars, json as js, process};

const SYSTEM: &str = include_str!("../../../assets/prompts/suggest.md");

#[derive(Debug, Clone, Deserialize)]
struct SuggestedChange {
    permission: String,
    allow: bool,
    reason: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Answer {
    changes: Vec<SuggestedChange>,
    summary: String,
}

fn schema() -> Value {
    let change = object_schema(&json!({
        "permission": {"type": "string"},
        "allow": {"type": "boolean"},
        "reason": {"type": "string"},
    }));
    object_schema(&json!({
        "changes": {"type": "array", "items": change},
        "summary": {"type": "string"},
    }))
}

/// All the assistant is told. `grants`: as the switches are now.
fn build_question(app: &App, grants: &Grants, sandbox: &str) -> String {
    let config = js::text(&app.info, "configDir");
    let config = (!config.is_empty()).then(|| format!(".config/{config}"));
    let folders: Vec<String> = config
        .into_iter()
        .chain(js::texts(&app.info, "dataDirs"))
        .collect();
    let or = |text: &str, otherwise: &str| -> String {
        if text.is_empty() { otherwise } else { text }.into()
    };
    let mut lines = vec![
        format!("app: {}", app.name),
        format!("description: {}", app.summary),
        format!("id: {}", app.id),
        format!("source: {}", or(&app.repo, "nixpkgs")),
        format!(
            "its folders in the home folder: {}",
            or(&folders.join(", "), "none")
        ),
        String::new(),
        "===== Permissions =====".into(),
    ];
    for one in all_permissions(grants) {
        let state = if grants.has(&one) {
            "allowed"
        } else {
            "denied"
        };
        let only_user = if one.is_common() {
            ""
        } else {
            " (only the user)"
        };
        lines.push(format!(
            "{state:<8} {}: {}{only_user}",
            one.name,
            or(&one.text, "no description")
        ));
    }
    if !sandbox.is_empty() {
        lines.extend([
            String::new(),
            "===== sandbox.nix, which the user wrote; it stays as it is =====".into(),
            first_chars(sandbox, 6000).into(),
        ]);
    }
    lines.join("\n")
}

/// What of the answer can be done.
fn apply(answer: &Answer, grants: &Grants) -> Suggestion {
    let known = all_permissions(grants);
    let mut changes: Vec<(&Permission, String)> = Vec::new();
    for change in &answer.changes {
        let Some(one) = known.iter().find(|one| one.name == change.permission) else {
            continue;
        };
        if change.allow == grants.has(one) || (change.allow && !one.is_common()) {
            continue;
        }
        let reason = first_chars(&collapse_whitespace(&change.reason), 300).to_owned();
        changes.retain(|(other, _)| *other != one);
        changes.push((one, reason));
    }
    let result = |changes: &[(&Permission, String)]| {
        let mut result = grants.clone();
        for (one, _) in changes {
            result.set(one, !grants.has(one));
        }
        result
    };
    if !result(&changes).has_window() {
        changes.retain(|(one, _)| !["wayland", "x11"].contains(&one.name.as_str()));
    }
    Suggestion {
        grants: result(&changes),
        reasons: changes
            .into_iter()
            .map(|(one, reason)| ((one.kind, one.name.clone()), reason))
            .collect(),
        summary: first_chars(&collapse_whitespace(&answer.summary), 300).into(),
    }
}

/// Ask. The configuration is only read.
pub fn suggest(
    updater: Arc<Updater>,
    app: &App,
    grants: &Grants,
    assistant: Option<AssistantChoice>,
) -> Result<Suggestion> {
    let changer = Changer::new(updater, assistant, Arc::new(|_| false));
    let name = changer.need_assistant()?.assistant.name();
    changer.emit(Event::Comparing(name));
    let file = changer
        .updater
        .repo
        .join(registry::added_folder())
        .join(&app.id)
        .join("sandbox.nix");
    let sandbox = std::fs::read(file).map_or(String::new(), process::lossy);
    let work = tempfile::Builder::new().prefix("nixbox-").tempdir()?;
    let question = build_question(app, grants, &sandbox);
    let answer = changer.think(work.path(), SYSTEM, &question, &schema(), false)?;
    let answer: Answer = serde_json::from_value(answer).map_err(|error| {
        Error::with_details("The assistant's answer cannot be used", error.to_string())
    })?;
    Ok(apply(&answer, grants))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structures::PermissionKind;

    fn grants(presets: &[&str], folders: &[&str]) -> Grants {
        let owned = |names: &[&str]| names.iter().map(|&name| name.to_owned()).collect();
        Grants {
            presets: owned(presets),
            folders: owned(folders),
        }
    }

    fn advise(grants: &Grants, changes: &[(&str, bool)]) -> Suggestion {
        let change = |(name, allow): &(&str, bool)| SuggestedChange {
            permission: (*name).into(),
            allow: *allow,
            reason: "why".into(),
        };
        let answer = Answer {
            changes: changes.iter().map(change).collect(),
            summary: " Fits  now. ".into(),
        };
        apply(&answer, grants)
    }

    #[test]
    fn only_real_changes_count() {
        let old = grants(&["wayland", "secrets", "odd"], &["Downloads"]);
        let advice = advise(
            &old,
            &[
                ("secrets", false),
                ("network", true),
                ("Downloads", false),
                ("Music", true),
                ("audio", false),
                ("nonsense", true),
                ("wayland", true),
            ],
        );
        assert_eq!(
            advice.grants,
            grants(&["wayland", "odd", "network"], &["Music"])
        );
        let mut names: Vec<&str> = advice
            .reasons
            .keys()
            .map(|(_, name)| name.as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["Downloads", "Music", "network", "secrets"]);
        assert_eq!(
            advice.reasons[&(crate::structures::PermissionKind::Preset, "network".into())],
            "why"
        );
        assert_eq!(advice.summary, "Fits now.");
    }

    #[test]
    fn a_window_stays_and_only_the_user_gives_the_rest() {
        let old = grants(&["wayland", "secrets", "odd"], &[]);
        assert!(advise(&old, &[("wayland", false)]).reasons.is_empty());
        assert_eq!(
            advise(&old, &[("wayland", false), ("x11", true)])
                .grants
                .presets,
            ["secrets", "odd", "x11"]
        );
        let old = grants(&["wayland"], &[]);
        assert!(advise(&old, &[("secrets", true)]).reasons.is_empty());
    }

    #[test]
    fn the_assistant_is_told_what_there_is() {
        let info = json!({"name": "Tool", "summary": "s", "kind": "gui", "command": "tool",
            "icon": "", "type": "nixpkgs", "configDir": "tool", "dataDirs": [".tool"]});
        let app = App::from_added("tool", &info).unwrap();
        let told = build_question(&app, &grants(&["wayland"], &[]), "{ }");
        for wanted in [
            "allowed  wayland: A window on Wayland",
            "denied   secrets: Saved passwords (only the user)",
            "source: nixpkgs",
            "home folder: .config/tool, .tool\n",
            "it stays as it is =====\n{ }",
        ] {
            assert!(told.contains(wanted), "{wanted}");
        }
    }
}
