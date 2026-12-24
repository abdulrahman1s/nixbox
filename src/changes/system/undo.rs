//! Take back one event of the history.
//!
//! App changes are undone forwards: the old pin or text goes back into today's
//! configuration and a new system is built, so everything done since then
//! stays. A system update cannot be taken apart like that; there the system
//! from before it is activated again.

use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use crate::changes::changer::{self, Change, Changer};
use crate::changes::updater::Updater;
use crate::changes::{history, pins};
use crate::config::registry;
use crate::structures::{
    ChangeResult, Confirm, Event, HistoryEntry, HistoryKind, Proposal, diff_listings, split_pair,
};
use crate::utils::{Error, Result, resolve};

/// `now` without the change from `old` to `new`.
fn revert_text(
    now: Option<String>,
    old: Option<&str>,
    new: Option<&str>,
    file: &str,
) -> Result<Option<String>> {
    if now.as_deref() == new {
        return Ok(old.map(str::to_owned));
    }
    if now.as_deref() == old {
        return Ok(now);
    }
    let (Some(now), Some(old), Some(new)) = (&now, old, new) else {
        return Err(Error::new(format!(
            "{file} was changed since then, so this cannot be undone automatically"
        )));
    };
    match changer::merge_text(now, new, old)? {
        None => Err(Error::new(format!(
            "{file} was changed in the same place since then, so this cannot be undone automatically"
        ))),
        text => Ok(text),
    }
}

struct EntryUndo(HistoryEntry);

impl Change for EntryUndo {
    fn run(self: Box<Self>, updater: Arc<Updater>, confirm: Confirm) -> Result<ChangeResult> {
        let event = self.0;
        let mut changer = Changer::new(updater, None, confirm);
        changer.run(|changer, tree, work, before| {
            let repo = changer.updater.repo.clone();
            changer.emit(Event::Finding);
            for (file, edit) in &event.edits {
                let (old, new) = split_pair(edit);
                let text = revert_text(
                    changer::read_optional(&tree.join(file))?,
                    old.as_str(),
                    new.as_str(),
                    file,
                )?;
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
                let (old, new) = split_pair(pins);
                let app = known.iter().find(|app| app.id == *id);
                if now.get(id).unwrap_or(&Value::Null) != new {
                    return Err(Error::new(format!(
                        "{} was changed again since then. Undo the newer change first",
                        app.map_or(id, |app| &app.name)
                    )));
                }
                let app = app.ok_or_else(|| Error::new(format!("{id} is not known any more")))?;
                changer
                    .pins
                    .push((app.clone(), Some(old.clone()).filter(|old| !old.is_null())));
                items.push((
                    app.name.clone(),
                    pins::pinned_version(new).to_owned(),
                    pins::pinned_version(old).to_owned(),
                ));
            }
            if changer.edits.is_empty() && changer.pins.is_empty() {
                return Err(Error::new("There is nothing to undo"));
            }
            pins::write_pins(tree, &changer.pins)?;
            let listing = before.listing()?;
            let (lost, gained) = diff_listings(&listing, &changer.listing(tree)?);

            let propose = |changer: &Changer, _: &Path| {
                let mut text: Vec<String> = items
                    .iter()
                    .filter(|(_, old, new)| !old.is_empty() && !new.is_empty())
                    .map(|(name, old, new)| format!("{name}: {old} → {new}"))
                    .collect();
                if !lost.is_empty() {
                    text.push(format!("Removes {}.", lost.join(", ")));
                }
                if !gained.is_empty() {
                    text.push(format!("Installs {} again.", gained.join(", ")));
                }
                text.push("Everything you did after it stays.".into());
                Proposal::new(
                    format!("Undo “{}”?", event.title()),
                    &text,
                    "Undo",
                    ("What changes", changer.shown()),
                )
            };
            let told = if items.is_empty() {
                vec![(event.names(), String::new(), String::new())]
            } else {
                items.clone()
            };
            let next_boot = changer.finish(
                tree,
                work,
                &listing,
                &propose,
                HistoryEntry {
                    undoes: event.time,
                    ..HistoryEntry::new(HistoryKind::Undo, told)
                },
            )?;
            registry::register(&repo);
            Ok(ChangeResult::Undone { next_boot })
        })
    }
}

/// Goes back to the system from before an event.
struct SystemUndo(HistoryEntry);

const SWITCH: &str = "bin/switch-to-configuration";

impl Change for SystemUndo {
    fn run(self: Box<Self>, up: Arc<Updater>, confirm: Confirm) -> Result<ChangeResult> {
        let _turn = up.take_turn()?;
        up.emit(Event::Finding);
        let (target, current) = (Path::new(&self.0.before), resolve(&up.machine.profile()));
        if !target.join(SWITCH).exists() {
            return Err(Error::new(
                "The system from before this update was cleaned up, so there is nothing to go back to",
            ));
        }
        if target == current {
            return Err(Error::new("That system is already the installed one"));
        }
        let next_boot = up.machine.must_wait(target);
        let since: Vec<String> = history::fetch(&up.state)
            .iter()
            .filter(|event| event.time > self.0.time)
            .take(6)
            .map(HistoryEntry::title)
            .collect();
        let mut text = vec!["The system from before this update is started again.".to_owned()];
        if !since.is_empty() {
            text.push(format!(
                "This also takes back what came after it: {}.",
                since.join("; ")
            ));
        }
        text.push("Your configuration files keep the new versions, so the next rebuild or update brings them back.".into());
        if next_boot {
            text.push("It has another graphics driver, so it takes effect after a restart.".into());
        }
        up.emit(Event::Asking);
        if !confirm(&Proposal::new(
            "Go back to the previous system?".into(),
            &text,
            "Go Back",
            ("What changes", up.machine.diff(target)),
        )) {
            return Err(Error::Cancelled);
        }
        let clean = up.machine.install(&up, target, next_boot)?;
        let mut event = HistoryEntry {
            undoes: self.0.time,
            ..HistoryEntry::about(HistoryKind::Undo, "System update", "")
        };
        (event.before, event.after) = (current.to_string_lossy().into(), self.0.before.clone());
        history::insert(&up.state, event);
        if !clean {
            return Err(Error::unclean("Installed", &up.now().log));
        }
        Ok(ChangeResult::Undone { next_boot })
    }
}

/// Why an event cannot be undone, None when it can.
pub fn find_obstacle(event: &HistoryEntry, repo: &Path) -> Option<&'static str> {
    if event.kind == HistoryKind::System || event.kind == HistoryKind::Undo && !event.is_apart() {
        let there = !event.before.is_empty() && Path::new(&event.before).join(SWITCH).exists();
        return (!there).then_some("The older system was cleaned up");
    }
    if !event.is_apart() {
        return Some("Nothing to undo");
    }
    let pins = pins::read_pins(repo).unwrap_or_default();
    let moved = event
        .pins
        .iter()
        .any(|(id, pin)| pins.get(id).unwrap_or(&Value::Null) != split_pair(pin).1);
    moved.then_some("Changed again since")
}

/// What undoes an event.
pub fn build(event: HistoryEntry) -> Box<dyn Change> {
    if event.is_apart() {
        Box::new(EntryUndo(event))
    } else {
        Box::new(SystemUndo(event))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::changes::apps::remove::tests::remover;
    use crate::changes::changer::tests::Case;
    use crate::structures::pair;

    #[test]
    fn what_came_after_stays() {
        let case = Case::new();
        for name in ["b", "f"] {
            case.run(remover(&case, name), true, None).unwrap();
        }
        let first = history::fetch(&case.state).remove(1);
        assert_eq!(
            (first.title().as_str(), find_obstacle(&first, &case.repo)),
            ("Removed b", None)
        );
        case.run(build(first.clone()), true, None).unwrap();
        assert_eq!(case.apps(), "[\n  a\n  b\n  c\n  d\n  e\n]\n");
        let events = history::fetch(&case.state);
        assert_eq!(
            events.iter().map(|event| event.kind).collect::<Vec<_>>(),
            [HistoryKind::Undo, HistoryKind::Remove, HistoryKind::Remove]
        );
        assert_eq!(history::undone(&events), [first.time.to_bits()].into());
        // Undoing the undo removes it again.
        case.run(build(events[0].clone()), true, None).unwrap();
        let events = history::fetch(&case.state);
        assert!(!case.apps().contains("  b\n"));
        assert_eq!(history::undone(&events), [events[1].time.to_bits()].into());
    }

    #[test]
    fn it_stops_at_a_conflict() {
        let case = Case::new();
        case.run(remover(&case, "b"), true, None).unwrap();
        std::fs::write(
            case.repo.join("apps.nix"),
            "[\n  a # mine\n  c # mine\n  d\n]\n",
        )
        .unwrap();
        let result = case.run(build(history::fetch(&case.state).remove(0)), true, None);
        assert!(result.unwrap_err().to_string().contains("same place"));
        let mut pinned = HistoryEntry::new(
            HistoryKind::Update,
            vec![("Tool".into(), "0.9".into(), "1.1".into())],
        );
        pinned.pins.insert(
            "tool".into(),
            pair(json!({"version": "0.9"}), json!({"version": "1.1"})),
        );
        assert_eq!(
            find_obstacle(&pinned, &case.repo),
            Some("Changed again since")
        );
        assert_eq!(
            find_obstacle(&HistoryEntry::new(HistoryKind::System, vec![]), &case.repo),
            Some("The older system was cleaned up")
        );
        assert_eq!(
            find_obstacle(&HistoryEntry::about(HistoryKind::Add, "x", ""), &case.repo),
            Some("Nothing to undo")
        );
    }
}
