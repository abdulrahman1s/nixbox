//! What the user chose, kept for the next time.

use std::path::Path;
use std::{fs, io};

use serde_json::{Map, Value, json};

use crate::ai::choice;
use crate::structures::{AssistantChoice, AssistantRequest};
use crate::utils::{cache, json as js};

pub fn load(state: &Path) -> Map<String, Value> {
    fs::read(state.join("settings.json"))
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default()
}

fn save(state: &Path, changes: &[(&str, Value)]) -> io::Result<()> {
    let mut saved = load(state);
    saved.extend(
        changes
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone())),
    );
    fs::create_dir_all(state)?;
    cache::replace(&state.join("settings.json"), &(js::to_ascii(&saved) + "\n"))
}

pub fn processors() -> u64 {
    std::thread::available_parallelism().map_or(1, |count| count.get() as u64)
}

/// Saved download bytes per second and build cores; 0 means no limit.
pub fn load_limits(state: &Path) -> (u64, u64) {
    let saved = load(state);
    let number = |name: &str| {
        saved
            .get(name)
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .max(0.0) as u64
    };
    (number("limit"), number("cores").min(processors()))
}

pub fn save_limits(state: &Path, limit: u64, cores: u64) -> io::Result<()> {
    save(state, &[("limit", json!(limit)), ("cores", json!(cores))])
}

/// Which assistant, model and effort to use: the saved ones, or those asked for.
pub fn load_choice(state: &Path, asked: &AssistantRequest) -> Option<AssistantChoice> {
    choice::choose(
        load(state).get("ai").unwrap_or(&Value::Null),
        asked,
        &choice::find_installed(),
    )
}

pub fn save_choice(state: &Path, chosen: &AssistantChoice) {
    let saved = load(state).get("ai").cloned().unwrap_or_default();
    // For the next time; this one works without it.
    if let Err(error) = save(state, &[("ai", choice::remember(saved, chosen))]) {
        log::warn!("The assistant could not be saved: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_that_cannot_be_saved() {
        let folder = tempfile::tempdir().unwrap();
        assert!(save_limits(&folder.path().join("new"), 1, 0).is_ok());
        let file = folder.path().join("file");
        fs::write(&file, "").unwrap();
        assert!(save_limits(&file, 1, 0).is_err());
    }
}
