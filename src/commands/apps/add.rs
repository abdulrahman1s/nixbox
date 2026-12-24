use crate::changes::apps::add::Adder;
use crate::changes::apps::install::Installer;
use crate::changes::changer::Change;
use crate::commands::args::AddArguments;
use crate::commands::terminal::{choose_assistant, run_change};
use crate::structures::ChangeResult;
use crate::utils::Result;

pub fn run(given: &AddArguments) -> Result<()> {
    let assistant = choose_assistant(&given.assistant)?;
    let sandbox = !given.no_sandbox;
    let change: Box<dyn Change> = if given.link.contains('/') {
        Box::new(Adder {
            link: given.link.clone(),
            sandbox,
            assistant,
        })
    } else {
        Box::new(Installer {
            attribute: given.link.clone(),
            sandbox,
            assistant,
        })
    };
    if let ChangeResult::Added {
        name,
        command,
        next_boot,
    } = run_change(change, &given.run)?
    {
        let how = if command.is_empty() {
            String::new()
        } else {
            format!(" Run it with: {command}")
        };
        let when = if next_boot { " Restart first." } else { "" };
        println!("{name} is installed.{how}{when}");
    }
    Ok(())
}
