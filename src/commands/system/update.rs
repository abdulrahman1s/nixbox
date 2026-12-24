use std::sync::Arc;

use crate::changes::system::status;
use crate::changes::system::update::SystemUpdate;
use crate::commands::args::SystemArguments;
use crate::commands::system::github;
use crate::commands::terminal::{agree, run as run_task, start};
use crate::config::paths;
use crate::structures::{DownloadEstimate, SystemPlan};
use crate::utils::{Result, first_chars, human_size_or};

pub fn run(given: &SystemArguments) -> Result<()> {
    let repo = paths::repo_path();
    let found = github::show(&repo);
    let (tip, ready) = found.map_or((None, None), |found| (found.tip, found.ready));
    let wanted = if given.newest {
        tip.clone()
    } else {
        ready.or_else(|| tip.clone())
    };
    let status = status::fetch(&repo, wanted.as_deref());
    let Some(rev) = status.rev else {
        println!(
            "The system is up to date: NixOS {}, packages from {}.",
            status.installed, status.installed_date
        );
        return Ok(());
    };
    if tip.is_some_and(|tip| tip != rev) {
        println!(
            "Installing the newest version that is already built. Use --newest for the one after it."
        );
    }
    println!(
        "System update {}. {}\n",
        first_chars(&rev, 7),
        status.summary
    );

    let updater = Arc::new(start(repo, &given.run)?.whole());
    let (control, asked) = (updater.control.clone(), given.run.clone());
    let allow = move |estimate: DownloadEstimate| {
        println!(
            "\n  {} to download, {} packages and settings to build",
            human_size_or(estimate.size, "Nothing"),
            estimate.builds
        );
        agree("Continue?", &asked, &control)
    };
    let confirm = |plan: &SystemPlan| {
        println!("\n\n{}", plan.diff);
        if plan.next_boot {
            println!("A driver changes, so this takes effect after a restart.");
        } else if plan.restart {
            println!("This includes a new kernel, so restart afterwards.");
        }
        agree("Install?", &given.run, &updater.control)
    };
    let update = SystemUpdate::new(updater.clone(), Some(rev), Box::new(allow));
    let plan = run_task(&updater, || update.run(&confirm))?;
    println!(
        "{}",
        if plan.next_boot || plan.restart {
            "Installed. Restart to finish."
        } else {
            "Installed."
        }
    );
    Ok(())
}
