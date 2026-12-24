//! What the user chose, kept for the next time.

use std::fs::{self};
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::ai;
use crate::util::{cache, json as js};

pub fn load_settings(state: &Path) -> Map<String, Value> {
    fs::read(state.join("settings.json")).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default()
}

fn save_setting(state: &Path, changes: &[(&str, Value)]) {
    let mut saved = load_settings(state);
    saved.extend(changes.iter().map(|(name, value)| ((*name).to_owned(), value.clone())));
    // Choices for the next time; the program works without them.
    let _ = fs::create_dir_all(state).and_then(|()| cache::replace(&state.join("settings.json"), &(js::ascii(&saved) + "\n")));
}

pub fn processors() -> u64 {
    std::thread::available_parallelism().map_or(1, |count| count.get() as u64)
}

/// Saved download bytes per second and build cores; 0 means no limit.
pub fn load_limits(state: &Path) -> (u64, u64) {
    let saved = load_settings(state);
    let number = |name: &str| saved.get(name).and_then(Value::as_f64).unwrap_or(0.0).max(0.0) as u64;
    (number("limit"), number("cores").min(processors()))
}

pub fn save_limits(state: &Path, limit: u64, cores: u64) {
    save_setting(state, &[("limit", json!(limit)), ("cores", json!(cores))]);
}

/// Which assistant, model and effort to use: the saved ones, or those asked for.
pub fn load_choice(state: &Path, asked: &ai::Asked) -> Option<ai::Choice> {
    ai::choice(load_settings(state).get("ai").unwrap_or(&Value::Null), asked, &ai::available())
}

pub fn save_choice(state: &Path, chosen: &ai::Choice) {
    let saved = load_settings(state).get("ai").cloned().unwrap_or_default();
    save_setting(state, &[("ai", ai::remember(saved, chosen))]);
}
