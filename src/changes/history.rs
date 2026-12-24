//! What this program installed, changed and removed, and how to undo it.
//!
//! One line of JSON per event in the state folder. An event keeps what undo
//! needs: the old and new text of edited files, the old and new version pins,
//! and the system before and after.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gtk::glib;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value, json};

use crate::util::json;

const KEEP: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Update,
    System,
    Add,
    Remove,
    Change,
    Undo,
}

fn plain<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    json::number(*value).serialize(serializer)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub kind: Kind,
    /// Name, old version, new version; versions can be "".
    pub items: Vec<(String, String, String)>,
    /// Store path of the system.
    #[serde(default)]
    pub before: String,
    #[serde(default)]
    pub after: String,
    /// {file: [old text, new text]}
    #[serde(default)]
    pub edits: Map<String, Value>,
    /// {app: [old pin, new pin]}
    #[serde(default)]
    pub pins: Map<String, Value>,
    /// `time` of the event this one took back.
    #[serde(default, serialize_with = "plain")]
    pub undoes: f64,
    #[serde(default, serialize_with = "plain")]
    pub time: f64,
}

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |time| time.as_secs_f64())
}

/// A time as people here read it, such as `%d %b %Y`.
pub fn shown_time(time: f64, format: &str) -> String {
    let shown = glib::DateTime::from_unix_local(time as i64).and_then(|time| time.format(format));
    shown.map_or(String::new(), Into::into)
}

/// An old and a new value, null for none.
pub fn pair(old: impl Into<Value>, new: impl Into<Value>) -> Value {
    json!([old.into(), new.into()])
}

/// The two sides of a `pair`.
pub fn sides(pair: &Value) -> (&Value, &Value) {
    (&pair[0], &pair[1])
}

impl Event {
    pub fn new(kind: Kind, items: Vec<(String, String, String)>) -> Self {
        Event { kind, items, before: String::new(), after: String::new(), edits: Map::new(), pins: Map::new(), undoes: 0.0, time: 0.0 }
    }

    /// About one app.
    pub fn about(kind: Kind, name: &str, new: &str) -> Self {
        Event::new(kind, vec![(name.into(), String::new(), new.into())])
    }

    pub fn names(&self) -> String {
        let names: Vec<&str> = self.items.iter().map(|(name, _, _)| name.as_str()).collect();
        if names.is_empty() { "System".into() } else { names.join(", ") }
    }

    pub fn title(&self) -> String {
        let verb = match self.kind {
            Kind::System => return "Updated the system".into(),
            Kind::Update => "Updated",
            Kind::Add => "Added",
            Kind::Remove => "Removed",
            Kind::Change => "Changed",
            Kind::Undo => "Took back:",
        };
        format!("{verb} {}", self.names())
    }

    pub fn detail(&self) -> String {
        let moved = self.items.iter().filter(|(_, old, new)| !old.is_empty() && !new.is_empty());
        let moved = moved.map(|(name, old, new)| if self.items.len() == 1 { format!("{old} → {new}") } else { format!("{name} {old} → {new}") });
        std::iter::once(shown_time(self.time, "%d %b %Y, %H:%M")).chain(moved).collect::<Vec<_>>().join(", ")
    }

    /// Whether single files or versions were changed, which can be taken back
    /// without the rest of the system.
    pub fn is_apart(&self) -> bool {
        !self.edits.is_empty() || !self.pins.is_empty()
    }
}

fn file(state: &Path) -> PathBuf {
    state.join("history.jsonl")
}

/// Never fails: the change itself has already happened.
pub fn record(state: &Path, mut event: Event) {
    if event.time == 0.0 {
        event.time = now();
    }
    let write = || {
        fs::create_dir_all(state)?;
        OpenOptions::new().create(true).append(true).open(file(state))?.write_all((json::line(&event) + "\n").as_bytes())?;
        let text = fs::read_to_string(file(state))?;
        let lines: Vec<&str> = text.lines().collect();
        if lines.len() > KEEP + 50 {
            let new = file(state).with_extension("new");
            fs::write(&new, lines[lines.len() - KEEP..].join("\n") + "\n")?;
            fs::rename(new, file(state))?;
        }
        std::io::Result::Ok(())
    };
    let _ = write();
}

/// Every event, newest first.
pub fn load(state: &Path) -> Vec<Event> {
    let text = fs::read_to_string(file(state)).unwrap_or_default();
    // A line can be cut short by a crash.
    let mut events: Vec<Event> = text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect();
    events.reverse();
    events
}

/// The times, as bits, of events that were taken back and not since brought
/// again.
pub fn undone(events: &[Event]) -> HashSet<u64> {
    let mut found = HashSet::new();
    for event in events.iter().rev().filter(|event| event.undoes != 0.0) {
        found.insert(event.undoes.to_bits());
        // Undoing an undo brings the original back.
        if let Some(original) = events.iter().find(|other| other.kind == Kind::Undo && other.time == event.undoes) {
            found.remove(&original.undoes.to_bits());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_look_as_they_always_did() {
        let folder = tempfile::tempdir().unwrap();
        let mut event = Event::about(Kind::Add, "Tool é", "1.0");
        event.edits.insert("a.nix".into(), pair(Value::Null, "x\n"));
        event.time = 1_766_570_000.25;
        record(folder.path(), event.clone());
        let line =
            r#"{"kind": "add", "items": [["Tool é", "", "1.0"]], "before": "", "after": "", "edits": {"a.nix": [null, "x\n"]}, "pins": {}, "undoes": 0, "time": 1766570000.25}"#;
        assert_eq!(fs::read_to_string(file(folder.path())).unwrap(), format!("{line}\n"));
        fs::write(file(folder.path()), format!("{line}\n{{\"kind\": \"add\", \"it\n{{\"kind\": \"new kind\", \"items\": []}}\n")).unwrap();
        assert_eq!(load(folder.path()), [event]);
    }

    #[test]
    fn only_the_last_ones_are_kept() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(file(folder.path()), "{}\n".repeat(KEEP + 50)).unwrap();
        record(folder.path(), Event::new(Kind::System, vec![]));
        assert_eq!(fs::read_to_string(file(folder.path())).unwrap().lines().count(), KEEP);
        assert_eq!(load(folder.path())[0].title(), "Updated the system");
    }
}
