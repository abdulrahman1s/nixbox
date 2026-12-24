use std::process::ExitCode;

use crate::commands::args::{Arguments, Command};
use crate::commands::{activity, apps, permissions, system};
use crate::config::settings::SETTINGS;
use crate::config::{paths, registry};
use crate::utils::{Error, Result, start_logging};

fn run_command(command: &Command) -> Result<()> {
    match command {
        Command::Check => apps::check::run(),
        Command::Update(given) => apps::update::run(given),
        Command::System(given) => system::update::run(given),
        Command::Github => system::github::run(),
        Command::Add(given) => apps::add::run(given),
        Command::Search(given) => apps::search::run(given),
        Command::Permissions(given) => permissions::run(given),
        Command::Remove(given) => apps::remove::run(given),
        Command::Fix(given) => apps::fix::run(given),
        Command::Activity(given) => activity::run(given),
        Command::History => system::history::run(),
        Command::Undo(given) => system::undo::run(given),
        Command::Notes(given) => apps::notes::run(given),
    }
}

/// Why this computer cannot run it, if so.
fn check_setup(command: Option<&Command>) -> Result<()> {
    if paths::repo_path().as_os_str().is_empty() {
        return Err(Error::new(
            "this computer is not set up for it; set programs.nixbox.flake in your NixOS configuration",
        ));
    }
    let needs_system = matches!(command, Some(Command::System(_) | Command::Github));
    if needs_system && SETTINGS.system.is_none() {
        return Err(Error::new(
            "system updates are off; see programs.nixbox.system",
        ));
    }
    Ok(())
}

pub fn run() -> ExitCode {
    let given = Arguments::read();
    start_logging("nixbox");
    let result = check_setup(given.command.as_ref()).and_then(|()| {
        registry::register(&paths::repo_path());
        given
            .command
            .as_ref()
            .map_or_else(crate::ui::run, run_command)
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::Cancelled) => {
            eprintln!(
                "Cancelled. Your configuration was not changed; a partial download continues next time."
            );
            ExitCode::FAILURE
        }
        Err(error) => {
            if !error.details().is_empty() {
                eprintln!("{}\n", error.details());
            }
            eprintln!("nixbox: {error}");
            ExitCode::FAILURE
        }
    }
}
