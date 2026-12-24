use crate::changes::history;
use crate::changes::system::undo;
use crate::config::paths;
use crate::utils::Result;

pub fn run() -> Result<()> {
    let events = history::fetch(&paths::state_path());
    if events.is_empty() {
        println!("Nothing yet. Updates, added and removed apps are listed here from now on.");
        return Ok(());
    }
    let (undone, repo) = (history::undone(&events), paths::repo_path());
    for (number, event) in events.iter().take(40).enumerate() {
        let state = if undone.contains(&event.time.to_bits()) {
            Some("undone")
        } else {
            undo::find_obstacle(event, &repo)
        };
        let state = state.map_or(String::new(), |state| format!("  ({state})"));
        let detail = event.detail();
        println!("{:>3}  {}\n     {detail}{state}", number + 1, event.title());
    }
    println!("\nnixbox undo <number> takes one back.");
    Ok(())
}
