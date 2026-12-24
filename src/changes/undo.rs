//! Take back one event of the history.
//!
//! App changes are undone forwards: the old pin or text goes back into today's
//! configuration and a new system is built, so everything done since then
//! stays. A system update cannot be taken apart like that; there the system
//! from before it is activated again.

use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use crate::apps::registry;
use crate::changes::change::{Change, Changer, Confirm, Done, Proposal, content, difference, merge_texts};
use crate::changes::event::Event;
use crate::changes::history::{Kind, sides};
use crate::changes::outcome::{Outcome, Stop, failed};
use crate::changes::pins::pinned_version;
use crate::changes::updater::Updater;
use crate::changes::{history, outcome, pins};
use crate::util::files::resolved;

/// `now` without the change from `old` to `new`.
fn reverse(now: Option<String>, old: Option<&str>, new: Option<&str>, file: &str) -> Outcome<Option<String>> {
    if now.as_deref() == new {
        return Ok(old.map(str::to_owned));
    }
    if now.as_deref() == old {
        return Ok(now);
    }
    let (Some(now), Some(old), Some(new)) = (&now, old, new) else { return Err(failed(format!("{file} was changed since then, so this cannot be undone automatically"))) };
    match merge_texts(now, new, old)? {
        None => Err(failed(format!("{file} was changed in the same place since then, so this cannot be undone automatically"))),
        text => Ok(text),
    }
}

struct Undoer(history::Event);

impl Change for Undoer {
    fn run(self: Box<Self>, updater: Arc<Updater>, confirm: Confirm) -> Outcome<Done> {
        let event = self.0;
        let mut changer = Changer::new(updater, None, confirm);
        changer.run(|changer, tree, work, before| {
            let repo = changer.updater.repo.clone();
            changer.emit(Event::Finding);
            for (file, edit) in &event.edits {
                let (old, new) = sides(edit);
                let text = reverse(content(&tree.join(file))?, old.as_str(), new.as_str(), file)?;
                changer.write(tree, file, text.as_deref())?;
            }
            registry::register(&repo);
            let mut known = registry::apps();
            registry::register(tree); // a removed app is known again
            let now_known = registry::apps();
            known.retain(|app| !now_known.contains(app));
            known.extend(now_known);
            let (now, mut items) = (pins::read_pins(tree)?, Vec::new());
            for (id, pins) in &event.pins {
                let (old, new) = sides(pins);
                let app = known.iter().find(|app| app.id == *id);
                if now.get(id).unwrap_or(&Value::Null) != new {
                    return Err(failed(format!("{} was changed again since then. Undo the newer change first", app.map_or(id, |app| &app.name))));
                }
                let app = app.ok_or_else(|| failed(format!("{id} is not known any more")))?;
                changer.pins.push((app.clone(), Some(old.clone()).filter(|old| !old.is_null())));
                items.push((app.name.clone(), pinned_version(new).to_owned(), pinned_version(old).to_owned()));
            }
            if changer.edits.is_empty() && changer.pins.is_empty() {
                return Err(failed("There is nothing to undo"));
            }
            pins::write_pins(tree, &changer.pins)?;
            let listing = before.listing()?;
            let (lost, gained) = difference(&listing, &changer.listing(tree)?);

            let propose = |changer: &Changer, _: &Path| {
                let mut text: Vec<String> =
                    items.iter().filter(|(_, old, new)| !old.is_empty() && !new.is_empty()).map(|(name, old, new)| format!("{name}: {old} → {new}")).collect();
                if !lost.is_empty() {
                    text.push(format!("Removes {}.", lost.join(", ")));
                }
                if !gained.is_empty() {
                    text.push(format!("Installs {} again.", gained.join(", ")));
                }
                text.push("Everything you did after it stays.".into());
                Proposal::new(format!("Undo “{}”?", event.title()), &text, "Undo", ("What changes", changer.shown()))
            };
            let told = if items.is_empty() { vec![(event.names(), String::new(), String::new())] } else { items.clone() };
            let next_boot = changer.finish(tree, work, &listing, &propose, history::Event { undoes: event.time, ..history::Event::new(Kind::Undo, told) })?;
            registry::register(&repo);
            Ok(Done::Undone { next_boot })
        })
    }
}

/// Goes back to the system from before an event.
struct SystemUndoer(history::Event);

const SWITCH: &str = "bin/switch-to-configuration";

impl Change for SystemUndoer {
    fn run(self: Box<Self>, up: Arc<Updater>, confirm: Confirm) -> Outcome<Done> {
        let _turn = up.take_turn()?;
        up.emit(Event::Finding);
        let (target, current) = (Path::new(&self.0.before), resolved(&up.machine.profile()));
        if !target.join(SWITCH).exists() {
            return Err(failed("The system from before this update was cleaned up, so there is nothing to go back to"));
        }
        if target == current {
            return Err(failed("That system is already the installed one"));
        }
        let next_boot = up.machine.must_wait(target);
        let since: Vec<String> = history::load(&up.state).iter().filter(|event| event.time > self.0.time).take(6).map(history::Event::title).collect();
        let mut text = vec!["The system from before this update is started again.".to_owned()];
        if !since.is_empty() {
            text.push(format!("This also takes back what came after it: {}.", since.join("; ")));
        }
        text.push("Your configuration files keep the new versions, so the next rebuild or update brings them back.".into());
        if next_boot {
            text.push("It has another graphics driver, so it takes effect after a restart.".into());
        }
        up.emit(Event::Asking);
        if !confirm(&Proposal::new("Go back to the previous system?".into(), &text, "Go Back", ("What changes", up.machine.diff(target)))) {
            return Err(Stop::Cancelled);
        }
        let clean = up.machine.install(&up, target, next_boot)?;
        let mut event = history::Event { undoes: self.0.time, ..history::Event::about(Kind::Undo, "System update", "") };
        (event.before, event.after) = (current.to_string_lossy().into(), self.0.before.clone());
        history::record(&up.state, event);
        if !clean {
            return Err(outcome::unclean("Installed", &up.now().log));
        }
        Ok(Done::Undone { next_boot })
    }
}

/// Why an event cannot be undone, None when it can.
pub fn possible(event: &history::Event, repo: &Path) -> Option<&'static str> {
    if event.kind == Kind::System || event.kind == Kind::Undo && !event.is_apart() {
        let there = !event.before.is_empty() && Path::new(&event.before).join(SWITCH).exists();
        return (!there).then_some("The older system was cleaned up");
    }
    if !event.is_apart() {
        return Some("Nothing to undo");
    }
    let pins = pins::read_pins(repo).unwrap_or_default();
    let moved = event.pins.iter().any(|(id, pin)| pins.get(id).unwrap_or(&Value::Null) != sides(pin).1);
    moved.then_some("Changed again since")
}

/// What undoes an event.
pub fn make(event: history::Event) -> Box<dyn Change> {
    if event.is_apart() { Box::new(Undoer(event)) } else { Box::new(SystemUndoer(event)) }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::changes::change::tests::Case;
    use crate::changes::history::{load, pair, undone};
    use crate::changes::remove::tests::remover;

    #[test]
    fn what_came_after_stays() {
        let case = Case::new();
        for name in ["b", "f"] {
            case.run(remover(&case, name), true, None).unwrap();
        }
        let first = load(&case.state).remove(1);
        assert_eq!((first.title().as_str(), possible(&first, &case.repo)), ("Removed b", None));
        case.run(make(first.clone()), true, None).unwrap();
        assert_eq!(case.apps(), "[\n  a\n  b\n  c\n  d\n  e\n]\n");
        let events = load(&case.state);
        assert_eq!(events.iter().map(|event| event.kind).collect::<Vec<_>>(), [Kind::Undo, Kind::Remove, Kind::Remove]);
        assert_eq!(undone(&events), [first.time.to_bits()].into());
        // Undoing the undo removes it again.
        case.run(make(events[0].clone()), true, None).unwrap();
        let events = load(&case.state);
        assert!(!case.apps().contains("  b\n"));
        assert_eq!(undone(&events), [events[1].time.to_bits()].into());
    }

    #[test]
    fn it_stops_at_a_conflict() {
        let case = Case::new();
        case.run(remover(&case, "b"), true, None).unwrap();
        std::fs::write(case.repo.join("apps.nix"), "[\n  a # mine\n  c # mine\n  d\n]\n").unwrap();
        let result = case.run(make(load(&case.state).remove(0)), true, None);
        assert!(result.unwrap_err().to_string().contains("same place"));
        let mut pinned = history::Event::new(Kind::Update, vec![("Tool".into(), "0.9".into(), "1.1".into())]);
        pinned.pins.insert("tool".into(), pair(json!({"version": "0.9"}), json!({"version": "1.1"})));
        assert_eq!(possible(&pinned, &case.repo), Some("Changed again since"));
        assert_eq!(possible(&history::Event::new(Kind::System, vec![]), &case.repo), Some("The older system was cleaned up"));
        assert_eq!(possible(&history::Event::about(Kind::Add, "x", ""), &case.repo), Some("Nothing to undo"));
    }
}
