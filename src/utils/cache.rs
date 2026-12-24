//! Answers kept from the last time, shown at once while new ones are fetched.

use std::fs;
use std::path::Path;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::utils::{json as js, now};

/// The data and when it was saved. `key` says what the answer depends on; an
/// answer for another key is not used.
pub fn load<T: DeserializeOwned>(state: &Path, name: &str, key: &Value) -> Option<(T, f64)> {
    let mut saved: Value =
        serde_json::from_slice(&fs::read(state.join("cache").join(format!("{name}.json"))).ok()?)
            .ok()?;
    if saved.get("key")? != key {
        return None;
    }
    let time = saved.get("time")?.as_f64()?;
    Some((
        serde_json::from_value(saved.get_mut("data")?.take()).ok()?,
        time,
    ))
}

/// Losing an answer only costs time, so a full disk is no error.
pub fn save(state: &Path, name: &str, data: &impl Serialize, key: &Value) {
    let place = state.join("cache");
    let text = js::to_ascii(&json!({"key": key, "time": now(), "data": data}));
    let _ = fs::create_dir_all(&place)
        .and_then(|()| replace(&place.join(format!("{name}.json")), &text));
}

/// Write a file of the state folder so that a crash leaves the old one.
pub fn replace(file: &Path, text: &str) -> std::io::Result<()> {
    let mut new = file.as_os_str().to_owned();
    new.push(".new");
    fs::write(&new, text)?;
    fs::rename(&new, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_for_the_same_key() {
        let folder = tempfile::tempdir().unwrap();
        save(folder.path(), "x", &[1], &json!(["a"]));
        assert_eq!(
            load::<Vec<u8>>(folder.path(), "x", &json!(["a"]))
                .unwrap()
                .0,
            [1]
        );
        assert!(load::<Vec<u8>>(folder.path(), "x", &json!(["b"])).is_none());
        assert!(load::<Vec<u8>>(folder.path(), "y", &Value::Null).is_none());
    }

    #[test]
    fn broken_files_count_as_none() {
        let folder = tempfile::tempdir().unwrap();
        save(folder.path(), "x", &1, &Value::Null);
        assert!(load::<u8>(folder.path(), "x", &Value::Null).is_some());
        for text in [
            "",
            "[]",
            "{}",
            "{\"key\": null",
            "3",
            "{\"key\": null, \"time\": 1, \"data\": \"text\"}",
        ] {
            fs::write(folder.path().join("cache/x.json"), text).unwrap();
            assert!(load::<u8>(folder.path(), "x", &Value::Null).is_none());
        }
    }

    #[test]
    fn a_full_disk_is_no_error() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("cache"), "a file in the way").unwrap();
        save(folder.path(), "x", &1, &Value::Null);
    }
}
