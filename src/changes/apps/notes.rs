use std::path::Path;

use serde::Serialize;

use crate::structures::{App, Notes};
use crate::utils::{Result, json as js, process};

/// Newest releases shown; the rest is a click away on the web. Each costs one
/// of the 60 requests GitHub allows per hour.
const MOST: usize = 8;

/// Notes newest first, and the number of older releases left out. They are
/// kept, so they open again without a connection.
pub fn fetch(
    app: &App,
    installed: &str,
    latest: &str,
    state: &Path,
) -> Result<(Vec<Notes>, usize)> {
    fetch_with(
        &state.join("notes").join(&app.id),
        installed,
        latest,
        || app.versions_between(installed, latest),
        &|version| app.fetch_notes(version),
    )
}

fn save(file: &Path, content: &impl Serialize) {
    let folder = file.parent().unwrap_or(file);
    let saved =
        std::fs::create_dir_all(folder).and_then(|()| std::fs::write(file, js::to_ascii(content)));
    if let Err(error) = saved {
        log::debug!("{} cannot be kept: {error}", file.display());
    }
}

fn load<T: serde::de::DeserializeOwned>(file: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

fn fetch_with(
    cache: &Path,
    installed: &str,
    latest: &str,
    versions: impl Fn() -> Result<Vec<String>>,
    notes: &(dyn Fn(&str) -> Result<Option<Notes>> + Sync),
) -> Result<(Vec<Notes>, usize)> {
    let index = cache.join(format!("{installed}..{latest}.json"));
    let versions = match load::<Vec<String>>(&index) {
        Some(versions) => versions,
        None => {
            let versions = versions()?;
            save(&index, &versions);
            versions
        }
    };
    let shown = &versions[..versions.len().min(MOST)];
    let found = process::parallel_map(shown, 4, |version| {
        let file = cache.join(format!("{version}.json"));
        if let Some(saved) = load::<Option<Notes>>(&file) {
            return Ok(saved);
        }
        let found = notes(version)?;
        save(&file, &found);
        Ok(found)
    });
    let found = found.into_iter().collect::<Result<Vec<_>>>()?;
    Ok((
        found.into_iter().flatten().collect(),
        versions.len() - shown.len(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_notes_need_no_connection() {
        let folder = tempfile::tempdir().unwrap();
        let notes = Notes {
            version: "1.2".into(),
            date: String::new(),
            text: "x".into(),
        };
        let one = |version: &str| Ok((version == "1.2").then(|| notes.clone()));
        let versions = || Ok(vec!["1.2".into(), "1.1".into()]);
        let wanted = (vec![notes.clone()], 0);
        assert_eq!(
            fetch_with(folder.path(), "1.0", "1.2", versions, &one).unwrap(),
            wanted
        );
        let again = fetch_with(
            folder.path(),
            "1.0",
            "1.2",
            || unreachable!(),
            &|_| unreachable!(),
        );
        assert_eq!(again.unwrap(), wanted);
    }
}
