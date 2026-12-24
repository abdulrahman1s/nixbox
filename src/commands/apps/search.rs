use crate::commands::args::SearchArguments;
use crate::config::paths;
use crate::nix::catalog;
use crate::structures::CatalogPackage;
use crate::utils::{Error, Result, first_chars};

/// Columns of the terminal, or a usual number of them.
fn terminal_width() -> usize {
    let told = std::env::var("COLUMNS")
        .ok()
        .and_then(|text| text.parse().ok());
    let asked = || {
        let size = rustix::termios::tcgetwinsize(std::io::stdout()).ok()?;
        Some(usize::from(size.ws_col))
    };
    told.or_else(asked)
        .filter(|width| *width > 0)
        .unwrap_or(110)
}

fn format_packages(found: &[&CatalogPackage], columns: usize) -> String {
    let names = found
        .iter()
        .map(|package| package.attribute.chars().count());
    let width = names.max().unwrap_or(0).min(32);
    let room = columns.saturating_sub(width + 18).max(30);
    let line = |package: &&CatalogPackage| {
        let summary = if package.summary.chars().count() <= room {
            package.summary.clone()
        } else {
            format!("{}…", first_chars(&package.summary, room - 1))
        };
        let version = first_chars(&package.version, 14);
        format!("{:<width$}  {version:<14}  {summary}\n", package.attribute)
    };
    found.iter().map(line).collect()
}

pub fn run(given: &SearchArguments) -> Result<()> {
    let state = paths::state_path();
    if !catalog::is_fresh(&state) {
        eprintln!("Getting the list of packages...");
    }
    let packages = catalog::fetch(&state)?;
    let found = catalog::search(&packages, &given.words.join(" "), given.most);
    let Some(first) = found.first() else {
        return Err(Error::new(
            "nothing found. An app that is not in nixpkgs can be added from its GitHub link",
        ));
    };
    print!("{}", format_packages(&found, terminal_width()));
    println!("\nInstall one with: nixbox add {}", first.attribute);
    Ok(())
}
