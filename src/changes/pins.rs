//! The versions files, and other files of the checkout.

use std::collections::HashMap;
use std::fs::{self};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::apps::app::App;
use crate::apps::registry;
use crate::changes::outcome::{Outcome, failed, failed_with, read_json};
use crate::util::json as js;
use crate::util::process::git;

const INSTALLED: &str = "etc/nixbox/installed.json";

pub type Pins = Map<String, Value>;

/// What to pin apps to, None to take one out.
pub type NewPins = Vec<(Arc<App>, Option<Value>)>;

fn pins_in(file: &Path) -> Outcome<Pins> {
    if !file.exists() {
        return Ok(Pins::new()); // nothing is pinned yet
    }
    match read_json(file)? {
        Value::Object(pins) => Ok(pins),
        _ => Err(failed(format!("{} holds no versions", file.display()))),
    }
}

pub fn read_pins(repo: &Path) -> Outcome<Pins> {
    read_pins_of(repo, &registry::pin_files())
}

fn read_pins_of(repo: &Path, files: &[&str]) -> Outcome<Pins> {
    let mut pins = Pins::new();
    for file in files {
        pins.extend(pins_in(&repo.join(file))?);
    }
    Ok(pins)
}

pub fn pinned_version(pin: &Value) -> &str {
    js::text(pin, "version")
}

/// Set pins in the versions files, leaving every other entry alone.
pub fn write_pins(repo: &Path, changes: &NewPins) -> Outcome<()> {
    let mut files: Vec<&str> = changes.iter().map(|(app, _)| app.file).collect();
    files.sort_unstable();
    files.dedup();
    for file in files {
        let mut content = pins_in(&repo.join(file))?;
        for (app, pin) in changes.iter().filter(|(app, _)| app.file == file) {
            match pin {
                Some(pin) => drop(content.insert(app.id.clone(), pin.clone())),
                None => drop(content.shift_remove(&app.id)),
            }
        }
        put(repo, file, Some(&js::file(&content)))?;
    }
    Ok(())
}

/// Write or delete a file of a checkout, and tell Git when it is new or gone:
/// a flake sees only files that Git knows.
pub fn put(root: &Path, file: &str, text: Option<&str>) -> Outcome<()> {
    let path = root.join(file);
    let tell_git = |words: &[&str]| match git(root, &[words, &["--", file]].concat()) {
        Ok(done) if done.worked() => Ok(()),
        Ok(done) => Err(failed_with(format!("Git did not accept {file}"), done.err)),
        Err(error) => Err(failed(format!("cannot start git: {error}"))),
    };
    let unwritable = |error: io::Error| failed(format!("{} cannot be written: {error}", path.display()));
    let folder = path.parent().unwrap_or(root);
    let Some(text) = text else {
        if path.symlink_metadata().is_ok() {
            fs::remove_file(&path).map_err(unwritable)?;
        }
        tell_git(&["rm", "--cached", "--quiet", "--force", "--ignore-unmatch"])?;
        // Folders that are empty now; this fails for the others.
        for parent in folder.ancestors().take_while(|parent| *parent != root) {
            if fs::remove_dir(parent).is_err() {
                break;
            }
        }
        return Ok(());
    };
    let known = path.metadata().map(|about| about.permissions());
    let mode = known.as_ref().map_or_else(|_| fs::Permissions::from_mode(0o644), Clone::clone);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    fs::create_dir_all(folder).map_err(unwritable)?;
    let mut new = tempfile::Builder::new().prefix(&format!(".{name}.")).tempfile_in(folder).map_err(unwritable)?;
    new.write_all(text.as_bytes()).and_then(|()| new.as_file().set_permissions(mode)).map_err(unwritable)?;
    new.persist(&path).map_err(|error| unwritable(error.error))?;
    if known.is_err() { tell_git(&["add"]) } else { Ok(()) }
}

/// Versions in the installed system; the pins for one built before it recorded
/// them.
pub fn installed_versions(repo: &Path, profile: &Path) -> Outcome<HashMap<String, String>> {
    let mut versions: HashMap<String, String> = read_pins(repo)?.iter().map(|(id, pin)| (id.clone(), pinned_version(pin).to_owned())).collect();
    let recorded = fs::read(profile.join(INSTALLED)).ok().and_then(|text| serde_json::from_slice::<HashMap<String, String>>(&text).ok());
    versions.extend(recorded.unwrap_or_default());
    Ok(versions)
}
