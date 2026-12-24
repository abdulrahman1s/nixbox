//! The apps that are known: those of the settings, and those of added-apps.

use std::path::Path;
use std::sync::{Arc, LazyLock, RwLock};

use serde_json::{Map, Value, json};

use crate::apps::app::{App, Kind};
use crate::apps::release::{Result, SourceError, wrong};
use crate::apps::version::VERSIONS;
use crate::config::settings::SETTINGS;
use crate::util::json as js;

/// In the order in which the window lists them.
pub const CATEGORIES: [&str; 9] = ["AI", "Development", "Internet", "Media", "Office", "Games", "System", "Terminal", "Other"];

/// Which files hold the pins; the same one twice when there is only one.
pub fn local() -> &'static str {
    &SETTINGS.pins
}

pub fn shared() -> &'static str {
    SETTINGS.shared_pins.as_deref().filter(|file| !file.is_empty()).unwrap_or(local())
}

pub fn pin_files() -> Vec<&'static str> {
    if shared() == local() { vec![local()] } else { vec![shared(), local()] }
}

/// Apps added from the window, a folder each (add.rs, nix/added-apps.nix).
pub fn added_folder() -> &'static str {
    &SETTINGS.added_apps
}

/// What an app.json may say about its releases, as in the module's `apps`.
const RELEASE: [&str; 12] = ["type", "attribute", "repo", "follow", "extension", "page", "tag", "asset", "pattern", "listTags", "allNotes", "extraFiles"];

const COMMON: [&str; 11] = ["id", "type", "pins", "name", "summary", "category", "icon", "package", "aliases", "hidden", "extraFiles"];

/// The app that an entry of the module's `apps` option describes.
pub fn define(info: &Value) -> Result<App> {
    let id = js::text(info, "id");
    let bad = |reason: String| SourceError::new(format!("the definition of {} is wrong: {reason}", if id.is_empty() { "an app" } else { id }));
    let given = info.as_object().ok_or_else(|| bad("it is no object".into()))?;
    let type_name = given.get("type").and_then(Value::as_str).unwrap_or("github");
    let kind = Kind::named(type_name).ok_or_else(|| bad(format!("unknown type '{type_name}'")))?;
    for (name, value) in given {
        if !value.is_null() && !COMMON.contains(&name.as_str()) && !kind.fields().contains(&name.as_str()) {
            return Err(bad(format!("'{name}' means nothing for the type {type_name}")));
        }
    }
    for name in ["id", "name", "summary"] {
        if !given.get(name).is_some_and(Value::is_string) {
            return Err(bad(format!("'{name}' is missing")));
        }
    }
    let text = |name: &str| given.get(name).and_then(Value::as_str).map(str::to_owned);
    let category = text("category").filter(|category| CATEGORIES.contains(&category.as_str())).unwrap_or_else(|| "Other".into());
    let extra = given.get("extraFiles").and_then(Value::as_object).into_iter().flatten();
    Ok(App {
        id: id.into(),
        name: text("name").unwrap_or_default(),
        summary: text("summary").unwrap_or_default(),
        file: if js::text(info, "pins") == "local" { local() } else { shared() },
        category,
        icon: text("icon"),
        package: text("package"),
        aliases: js::texts(info, "aliases"),
        hidden: js::flag(info, "hidden", false),
        added: false,
        extra: extra.filter_map(|(name, path)| Some((name.clone(), path.as_str()?.to_owned()))).collect(),
        indirect: false,
        kernel_module: false,
        gui: false,
        confined: false,
        fixable: false,
        info: Value::Null,
        kind,
        repo: text("repo").unwrap_or_default(),
        asset: text("asset").unwrap_or_default(),
        tag: text("tag").unwrap_or_else(|| "v{v}".into()),
        list_tags: js::flag(info, "listTags", false),
        pattern: text("pattern").unwrap_or_else(|| VERSIONS.into()),
        all_notes: js::flag(info, "allNotes", true),
        commits: js::text(info, "follow") == "commits",
        extension: text("extension").unwrap_or_default(),
        page: text("page").unwrap_or_default(),
        attribute: text("attribute").filter(|name| !name.is_empty()).unwrap_or_else(|| id.into()),
    })
}

/// The app that an added-apps/<id>/app.json describes.
pub fn added_app(id: &str, info: &Value) -> Result<App> {
    for name in ["name", "summary", "icon", "command"] {
        if !info.get(name).is_some_and(Value::is_string) {
            return wrong(format!("the definition of {id} is wrong: '{name}' is missing"));
        }
    }
    let command = js::text(info, "command");
    let mut given: Map<String, Value> = RELEASE.iter().filter_map(|name| Some(((*name).to_owned(), info.get(*name)?.clone()))).collect();
    for name in ["name", "summary", "icon", "category"] {
        given.insert(name.into(), info.get(name).cloned().unwrap_or_default());
    }
    given.insert("id".into(), json!(id));
    given.insert("pins".into(), json!("local"));
    let mut app = define(&Value::Object(given))?;
    app.icon = app.icon.filter(|icon| !icon.is_empty());
    app.aliases = Some(command.to_owned()).filter(|command| !command.is_empty()).into_iter().chain(js::texts(info, "aliases")).collect();
    app.added = true;
    app.indirect = !js::flag(info, "install", true);
    app.kernel_module = js::flag(info, "kernelModule", false);
    // Themes and libraries have no command.
    app.fixable = !command.is_empty() && !app.repo.is_empty();
    app.gui = js::text(info, "kind") == "gui";
    app.confined = app.gui && js::flag(info, "sandbox", true);
    app.info = info.clone();
    Ok(app)
}

fn configured() -> Vec<Arc<App>> {
    let define = |info| match define(info) {
        Ok(app) => Arc::new(app),
        Err(error) => {
            eprintln!("nixbox: {error}");
            std::process::exit(1)
        }
    };
    SETTINGS.apps.iter().map(define).collect()
}

static APPS: LazyLock<RwLock<Vec<Arc<App>>>> = LazyLock::new(|| RwLock::new(configured()));

/// Every app that is known now.
pub fn apps() -> Vec<Arc<App>> {
    APPS.read().unwrap_or_else(|broken| broken.into_inner()).clone()
}

/// The apps of a checkout's added-apps folder.
fn found_in(repo: &Path) -> Vec<App> {
    let Ok(folders) = std::fs::read_dir(repo.join(added_folder())) else { return Vec::new() };
    let mut folders: Vec<_> = folders.filter_map(|entry| Some(entry.ok()?.path())).collect();
    folders.sort();
    // Nix reports what is wrong with one that cannot be read.
    let read = |folder: &std::path::PathBuf| added_app(folder.file_name()?.to_str()?, &serde_json::from_str(&std::fs::read_to_string(folder.join("app.json")).ok()?).ok()?).ok();
    folders.iter().filter_map(read).collect()
}

/// Bring the known apps in line with the added-apps folder of a checkout.
pub fn register(repo: &Path) {
    let mut found = found_in(repo);
    let mut apps = APPS.write().unwrap_or_else(|broken| broken.into_inner());
    apps.retain(|app| !app.added || found.contains(app));
    for app in apps.iter_mut().filter(|app| app.added) {
        if let Some(place) = found.iter().position(|other| other == app.as_ref()) {
            *app = Arc::new(found.remove(place));
        }
    }
    let new: Vec<_> = found.into_iter().filter(|app| !apps.iter().any(|known| known.as_ref() == app)).map(Arc::new).collect();
    apps.extend(new);
}

/// The app with this id, name or other name.
pub fn find(name: &str) -> Option<Arc<App>> {
    let wanted = name.to_lowercase();
    apps().into_iter().find(|app| app.id == wanted || app.name.to_lowercase() == wanted || app.aliases.contains(&wanted))
}

/// The app with exactly this id, as it is now.
pub fn by_id(id: &str) -> Option<Arc<App>> {
    apps().into_iter().find(|app| app.id == id)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Tests that add apps to the known ones take turns.
    pub fn alone() -> impl Drop {
        static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        struct Turn(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);
        impl Drop for Turn {
            fn drop(&mut self) {
                register(Path::new("/nonexistent"));
            }
        }
        Turn(TURN.lock().unwrap_or_else(|broken| broken.into_inner()))
    }

    pub fn tool(more: Value) -> App {
        let mut info = json!({"id": "tool", "name": "Tool", "summary": ""});
        info.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        define(&info).unwrap()
    }

    #[test]
    fn names() {
        assert_eq!(find("Brave").unwrap().id, "brave-origin");
        assert!(find("blender").is_none());
    }

    #[test]
    fn a_wrong_definition_is_named() {
        for more in [json!({"speed": 1}), json!({"type": "npm", "asset": "x"}), json!({"type": "ftp"}), json!({"name": null})] {
            let mut info = json!({"id": "tool", "name": "Tool", "summary": ""});
            info.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            assert!(define(&info).unwrap_err().message.contains("tool"), "{more}");
        }
        assert_eq!((tool(json!({"pins": "local"})).file, tool(json!({})).file), (local(), shared()));
    }

    #[test]
    fn added_apps_from_elsewhere() {
        let added = |more: Value| {
            let mut info = json!({"name": "Tool", "summary": "s", "command": "tool", "icon": "", "configDir": "", "dataDirs": []});
            info.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            added_app("tool", &info).unwrap()
        };
        let app = added(json!({"type": "npm", "aliases": ["t"]}));
        assert_eq!(
            (app.url("2").unwrap().as_str(), app.file, app.added, app.aliases),
            ("https://registry.npmjs.org/tool/-/tool-2.tgz", local(), true, vec!["tool".into(), "t".into()])
        );
        let app = added(json!({"repo": "o/tool", "asset": "tool-{v}", "extraFiles": {"icon": "a.png"}, "allNotes": false}));
        assert_eq!(
            (app.url("2").unwrap().as_str(), app.extra, app.all_notes),
            ("https://github.com/o/tool/releases/download/v2/tool-2", vec![("icon".into(), "a.png".into())], false)
        );
        assert!(app.fixable);
        let app = added(json!({"command": "", "type": "source", "repo": "o/tool", "install": false, "kernelModule": true}));
        assert_eq!((app.aliases.len(), app.fixable, app.indirect, app.kernel_module), (0, false, true, true));
    }
}
