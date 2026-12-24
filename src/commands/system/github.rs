use std::path::Path;

use crate::changes::system::{github, status};
use crate::config::paths;
use crate::structures::{CacheState, GithubStatus, describe_status};
use crate::utils::{Result, first_chars, plural};

/// Print the state of the configuration on GitHub, None when it cannot be
/// checked.
pub fn show(repo: &Path) -> Option<GithubStatus> {
    let prefetched = status::prefetched();
    let state = paths::state_path();
    let found = match github::fetch(&state, repo, prefetched.as_deref()) {
        Ok(found) => found,
        Err(error) => {
            println!("GitHub could not be checked: {error}\n");
            return None;
        }
    };
    let (title, text) = describe_status(&found);
    println!("{title}");
    if !text.is_empty() {
        println!("{text}");
    }
    if !found.run.is_empty() && found.cache != CacheState::Ready {
        println!("{}", found.run);
    }
    if found.failures > 0 {
        println!(
            "The nightly update on GitHub failed {} time{} in a row: {}",
            found.failures,
            plural(found.failures),
            found.failure
        );
    }
    if found.unpushed {
        println!(
            "Your configuration has commits that are not on GitHub; push or rebase them before a system update."
        );
    }
    println!();
    Some(found)
}

pub fn run() -> Result<()> {
    let Some(found) = show(&paths::repo_path()) else {
        return Ok(());
    };
    for commit in &found.commits {
        let ready = found.ready.as_ref() == Some(&commit.sha);
        let mark = if ready { "ready" } else { "" };
        println!(
            "  {}  {}  {mark:<5}  {}",
            first_chars(&commit.sha, 7),
            commit.date,
            commit.title
        );
    }
    if found.changes.is_empty() {
        return Ok(());
    }
    let names = found
        .changes
        .iter()
        .map(|change| change.name.chars().count());
    let width = names.max().unwrap_or(0);
    let rev = found.ready.or(found.tip).unwrap_or_default();
    println!("\nWhat {} brings:", first_chars(&rev, 7));
    for change in &found.changes {
        println!(
            "  {:<width$}  {} -> {}",
            change.name, change.old, change.new
        );
    }
    Ok(())
}
