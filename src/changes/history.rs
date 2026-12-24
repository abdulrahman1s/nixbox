//! What this program installed, changed and removed, and how to undo it.
//!
//! One line of JSON per event in the state folder. An event keeps what undo
//! needs: the old and new text of edited files, the old and new version pins,
//! and the system before and after.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::structures::{HistoryEntry, HistoryKind};
use crate::utils::{json as js, now};

const KEEP: usize = 500;

fn file(state: &Path) -> PathBuf {
    state.join("history.jsonl")
}

/// Never fails: the change itself has already happened.
pub fn insert(state: &Path, mut event: HistoryEntry) {
    if event.time == 0.0 {
        event.time = now();
    }
    let write = || {
        fs::create_dir_all(state)?;
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(file(state))?
            .write_all((js::to_line(&event) + "\n").as_bytes())?;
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
pub fn fetch(state: &Path) -> Vec<HistoryEntry> {
    let text = fs::read_to_string(file(state)).unwrap_or_default();
    // A line can be cut short by a crash.
    let mut events: Vec<HistoryEntry> = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    events.reverse();
    events
}

/// The times, as bits, of events that were taken back and not since brought
/// again.
pub fn undone(events: &[HistoryEntry]) -> HashSet<u64> {
    let mut found = HashSet::new();
    for event in events.iter().rev().filter(|event| event.undoes != 0.0) {
        found.insert(event.undoes.to_bits());
        // Undoing an undo brings the original back.
        if let Some(original) = events
            .iter()
            .find(|other| other.kind == HistoryKind::Undo && other.time == event.undoes)
        {
            found.remove(&original.undoes.to_bits());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::structures::pair;

    #[test]
    fn lines_look_as_they_always_did() {
        let folder = tempfile::tempdir().unwrap();
        let mut event = HistoryEntry::about(HistoryKind::Add, "Tool é", "1.0");
        event.edits.insert("a.nix".into(), pair(Value::Null, "x\n"));
        event.time = 1_766_570_000.25;
        insert(folder.path(), event.clone());
        let line = r#"{"kind": "add", "items": [["Tool é", "", "1.0"]], "before": "", "after": "", "edits": {"a.nix": [null, "x\n"]}, "pins": {}, "undoes": 0, "time": 1766570000.25}"#;
        assert_eq!(
            fs::read_to_string(file(folder.path())).unwrap(),
            format!("{line}\n")
        );
        fs::write(
            file(folder.path()),
            format!(
                "{line}\n{{\"kind\": \"add\", \"it\n{{\"kind\": \"new kind\", \"items\": []}}\n"
            ),
        )
        .unwrap();
        assert_eq!(fetch(folder.path()), [event]);
    }

    #[test]
    fn only_the_last_ones_are_kept() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(file(folder.path()), "{}\n".repeat(KEEP + 50)).unwrap();
        insert(
            folder.path(),
            HistoryEntry::new(HistoryKind::System, vec![]),
        );
        assert_eq!(
            fs::read_to_string(file(folder.path()))
                .unwrap()
                .lines()
                .count(),
            KEEP
        );
        assert_eq!(fetch(folder.path())[0].title(), "Updated the system");
    }
}
