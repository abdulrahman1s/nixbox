use std::sync::Arc;

use crate::changes::apps::check;
use crate::commands::args::UpdateArguments;
use crate::commands::terminal::{agree, run as run_task, start};
use crate::config::{paths, registry};
use crate::structures::{App, UpdatePlan};
use crate::utils::{Error, Result};

/// The apps with these names, each once.
fn find_apps(names: &[String]) -> Result<Vec<Arc<App>>> {
    let mut apps: Vec<Arc<App>> = Vec::new();
    for name in names {
        let Some(app) = registry::find(name).filter(|app| !app.hidden) else {
            let known: Vec<String> = registry::apps()
                .iter()
                .filter(|app| !app.hidden && !app.unpinned())
                .map(|app| app.id.clone())
                .collect();
            return Err(Error::new(format!(
                "'{name}' has no release of its own here. Apps: {}\nEverything else is updated together with the system.",
                known.join(", ")
            )));
        };
        if app.unpinned() {
            return Err(Error::new(format!(
                "{} comes from nixpkgs, so new versions come with a system update",
                app.name
            )));
        }
        if !apps.contains(&app) {
            apps.push(app);
        }
    }
    Ok(apps)
}

fn describe(plan: &UpdatePlan) -> String {
    let mut text = String::new();
    for (app, old, new) in &plan.updates {
        text += &format!("  {}: {old} -> {new}\n", app.name);
    }
    for app in &plan.failed {
        text += &format!("  {}: did not build, left as it is\n", app.name);
    }
    for reason in &plan.skipped {
        text += &format!("  {reason}\n");
    }
    if !plan.other_changes.is_empty() {
        text += "\nThis also changes:\n";
        for change in &plan.other_changes {
            text += &format!("  {change}\n");
        }
    }
    if plan.pending_edits {
        text += "\nYour configuration has edits that are not active yet; they are installed too.\n";
    }
    if plan.next_boot {
        text += "\nThis takes effect after a restart.\n";
    }
    text
}

pub fn run(given: &UpdateArguments) -> Result<()> {
    let repo = paths::repo_path();
    let apps = if given.all {
        let found = check::fetch(&repo, false)?;
        let outdated = found.into_iter().filter(|status| status.outdated());
        outdated.map(|status| status.app).collect()
    } else {
        find_apps(&given.names)?
    };
    if apps.is_empty() {
        println!("Every app is up to date.");
        return Ok(());
    }
    let updater = Arc::new(start(repo, &given.run)?);
    let confirm = |plan: &UpdatePlan| {
        print!("\n{}", describe(plan));
        agree("Install?", &given.run, &updater.control)
    };
    let plan = run_task(&updater, || updater.update(&apps, &confirm))?;
    println!(
        "{}",
        if plan.next_boot {
            "Installed. Restart to use it."
        } else {
            "Installed. Reopen the app to use the new version."
        }
    );
    Ok(())
}
