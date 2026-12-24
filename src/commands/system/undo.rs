use crate::changes::history;
use crate::changes::system::undo;
use crate::commands::args::UndoArguments;
use crate::commands::terminal::run_change;
use crate::config::paths;
use crate::structures::ChangeResult;
use crate::utils::{Error, Result};

pub fn run(given: &UndoArguments) -> Result<()> {
    let events = history::fetch(&paths::state_path());
    let event = given
        .number
        .checked_sub(1)
        .and_then(|place| events.get(place));
    let event = event.ok_or_else(|| Error::new("there is no such entry in `nixbox history`"))?;
    if history::undone(&events).contains(&event.time.to_bits()) {
        return Err(Error::new("It was already undone"));
    }
    if let Some(reason) = undo::find_obstacle(event, &paths::repo_path()) {
        return Err(Error::new(reason));
    }
    let result = run_change(undo::build(event.clone()), &given.run)?;
    let restart = matches!(result, ChangeResult::Undone { next_boot: true });
    println!(
        "Undone.{}",
        if restart { " Restart to finish." } else { "" }
    );
    Ok(())
}
