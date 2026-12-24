use crate::changes::apps::remove::Remover;
use crate::commands::args::RemoveArguments;
use crate::commands::terminal::{choose_assistant, run_change};
use crate::structures::ChangeResult;
use crate::utils::{Result, human_size};

pub fn run(given: &RemoveArguments) -> Result<()> {
    let remover = Remover::new(&given.name, "", choose_assistant(&given.assistant)?);
    let ChangeResult::Removed(removed) = run_change(Box::new(remover), &given.run)? else {
        return Ok(());
    };
    println!(
        "{} is removed. The Clean Up page of the window frees its space.",
        removed.name
    );
    if !removed.folders.is_empty() {
        println!("Its settings and files are still in:");
    }
    for (folder, size) in &removed.folders {
        println!("  {}  {}", folder.display(), human_size(*size));
    }
    Ok(())
}
