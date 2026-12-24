use std::sync::Arc;

use crate::changes::permissions::edit::PermissionEditor;
use crate::changes::permissions::{find_holders, suggest};
use crate::commands::args::PermissionArguments;
use crate::commands::terminal::{agree, choose_assistant, run as run_task, run_change, start};
use crate::config::{paths, registry};
use crate::structures::{App, ChangeResult, Grants, PermissionKind, Suggestion, all_permissions};
use crate::utils::{Error, Result};

fn names(apps: &[Arc<App>]) -> String {
    let names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
    names.join(", ")
}

fn list_holders() {
    let (having, free) = find_holders();
    for (permission, apps) in &having {
        println!(
            "{} ({}): {}",
            permission.title,
            permission.name,
            names(apps)
        );
    }
    if !free.is_empty() {
        println!(
            "\nWithout a sandbox, so they can use everything: {}",
            names(&free)
        );
    }
}

fn list_permissions(app: &App, grants: &Grants) {
    for one in all_permissions(grants) {
        let state = if grants.has(&one) { "yes" } else { "-" };
        println!("{state:<4} {:<20} {}", one.name, one.text);
    }
    println!(
        "\nChange them with: nixbox permissions {} --allow <name> --deny <name>",
        app.id
    );
}

fn show_suggestion(advice: &Suggestion) {
    println!("\n{}", advice.summary);
    let mut reasons: Vec<_> = advice.reasons.iter().collect();
    reasons.sort_by_key(|((kind, name), _)| (*kind == PermissionKind::Folder, name));
    for ((_, name), why) in reasons {
        let allowed = advice.grants.names().any(|allowed| allowed == name);
        let verb = if allowed { "allow" } else { "deny" };
        println!("  {verb:<6} {name:<16} {why}");
    }
    if advice.reasons.is_empty() {
        println!("No changes are suggested.");
    }
}

/// Ask the assistant; None when nothing is to be changed.
fn find_suggested(
    app: &App,
    grants: &Grants,
    given: &PermissionArguments,
) -> Result<Option<Grants>> {
    let assistant = choose_assistant(&given.assistant)?;
    let updater = Arc::new(start(paths::repo_path(), &given.run)?);
    let advice = run_task(&updater, || {
        suggest(updater.clone(), app, grants, assistant)
    })?;
    show_suggestion(&advice);
    if advice.reasons.is_empty() {
        return Ok(Some(grants.clone()));
    }
    let agreed = agree("Try these permissions?", &given.run, &updater.control);
    Ok(agreed.then_some(advice.grants))
}

pub fn run(given: &PermissionArguments) -> Result<()> {
    let Some(name) = &given.name else {
        list_holders();
        return Ok(());
    };
    let app = registry::find(name).filter(|app| app.added);
    let app = app.ok_or_else(|| {
        Error::new(format!(
            "'{name}' is not one of the apps in {}",
            registry::added_folder()
        ))
    })?;
    if !app.sandboxed {
        return Err(Error::new(format!(
            "{} runs without a sandbox, so it can use everything",
            app.name
        )));
    }
    let old = Grants::from(&app.info);
    if !given.suggest && given.allow.is_empty() && given.deny.is_empty() {
        list_permissions(&app, &old);
        return Ok(());
    }
    let changed = old.changed(&given.allow, &given.deny).map_err(|unknown| {
        Error::new(format!(
            "there is no permission called '{unknown}'; see nixbox permissions {}",
            app.id
        ))
    })?;
    let grants = if given.suggest {
        let suggested = find_suggested(&app, &changed, given)?;
        suggested.ok_or_else(|| Error::new("nothing was changed"))?
    } else {
        changed
    };
    if given.suggest && grants == old {
        return Ok(());
    }
    let editor = PermissionEditor {
        id: app.id.clone(),
        grants,
    };
    if let ChangeResult::Changed { name, next_boot } = run_change(Box::new(editor), &given.run)? {
        let how = if next_boot {
            "Restart to apply them."
        } else {
            "Close and open it to apply them."
        };
        println!("The permissions of {name} are changed. {how}");
    }
    Ok(())
}
