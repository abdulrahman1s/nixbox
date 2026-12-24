use crate::changes::apps::notes;
use crate::changes::pins;
use crate::commands::args::NotesArguments;
use crate::config::{paths, registry};
use crate::utils::{Error, Result};

pub fn run(given: &NotesArguments) -> Result<()> {
    let app = registry::find(&given.name).filter(|app| !app.hidden);
    let app = app.ok_or_else(|| {
        Error::new(format!(
            "'{}' is not one of the apps in `nixbox check`",
            given.name
        ))
    })?;
    if app.unpinned() {
        return Err(Error::new(format!(
            "{} comes from nixpkgs, which has no release notes",
            app.name
        )));
    }
    let versions = pins::installed_versions(&paths::repo_path(), &paths::system_profile())?;
    let installed = versions.get(&app.id).map_or("", String::as_str);
    let latest = app.latest()?;
    let (found, older) = notes::fetch(&app, installed, &latest, &paths::state_path())?;
    for entry in &found {
        println!(
            "# {} {}  ({})\n\n{}\n",
            app.name, entry.version, entry.date, entry.text
        );
    }
    if found.is_empty() {
        println!("{} publishes no notes for {latest}.", app.name);
    }
    if older > 0 {
        print!("{older} older releases are not shown. ");
    }
    println!("{}", app.notes_url(&latest));
    Ok(())
}
