//! What a package of nixpkgs says about itself.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::changes::apps::writer::list_commands;
use crate::utils::{
    Error, Result, collapse_whitespace, find_all, first_chars, group, is_match, process, regex,
};

/// Categories of desktop entries and ours, the telling ones first.
const KNOWN: [(&str, &str); 11] = [
    ("Game", "Games"),
    ("Development", "Development"),
    ("Office", "Office"),
    ("Graphics", "Media"),
    ("AudioVideo", "Media"),
    ("Audio", "Media"),
    ("Video", "Media"),
    ("Network", "Internet"),
    ("System", "System"),
    ("Settings", "System"),
    ("Utility", "System"),
];

/// What Nix says about the package.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Facts {
    pub path: String,
    pub version: String,
    pub summary: String,
    pub homepage: String,
    pub command: String,
}

/// The fields of a desktop entry.
pub type DesktopEntry = BTreeMap<String, String>;

/// The entries that a menu shows, by file name.
pub fn read_desktop_entries(package: &Path) -> BTreeMap<String, DesktopEntry> {
    let files = std::fs::read_dir(package.join("share/applications"));
    files
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|file| {
            let name = file.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".desktop") {
                return None;
            }
            let text = process::lossy(std::fs::read(file.path()).ok()?);
            let main = text.split("\n[").next().unwrap_or_default();
            let entry: DesktopEntry = find_all(
                regex!(r"(?m)^([A-Za-z]+)[^\S\n]*=[^\S\n]*(.*?)[^\S\n]*$"),
                main,
            )
            .map(|found| (group(&found, 1).into(), group(&found, 2).into()))
            .collect();
            let hidden = field(&entry, "NoDisplay").eq_ignore_ascii_case("true");
            let kind = field(&entry, "Type");
            (!hidden && ["", "Application"].contains(&kind)).then_some((name, entry))
        })
        .collect()
}

fn field<'a>(entry: &'a DesktopEntry, name: &str) -> &'a str {
    entry.get(name).map_or("", String::as_str)
}

/// The command that a desktop entry starts.
fn program_of(entry: &DesktopEntry) -> &str {
    let last = |word: &'_ str| word.rsplit('/').next().map_or(0, str::len);
    let mut words = field(entry, "Exec")
        .split_whitespace()
        .map(|word| word.trim_matches('"'))
        .map(|word| &word[word.len() - last(word)..])
        .peekable();
    words.next_if_eq(&"env");
    words.find(|word| !word.contains('=')).unwrap_or_default()
}

/// The summary of a package, in one short line.
fn shorten_summary(text: &str) -> String {
    let summary = collapse_whitespace(text);
    let summary = summary.trim_end_matches('.');
    if summary.chars().count() <= 80 {
        return summary.into();
    }
    let start = first_chars(summary, 77);
    let start = start.rsplit_once(' ').map_or(start, |(words, _)| words);
    format!("{start}…")
}

/// What the package itself says: the app.json without permissions.
pub fn read_info(
    package: &Path,
    id: &str,
    attribute: &str,
    facts: &Facts,
) -> Result<Map<String, Value>> {
    let mut programs = list_commands(package);
    programs.retain(|name| !name.starts_with('.'));
    let Some(first) = programs.first() else {
        return Err(Error::new(format!(
            "{id} holds no program. It is probably a library or a set of files, which only other packages use"
        )));
    };
    let mut entries = read_desktop_entries(package);
    entries.retain(|_, entry| !field(entry, "Terminal").eq_ignore_ascii_case("true"));
    let own = [facts.command.as_str(), id];
    let main = entries
        .iter()
        .find(|(_, entry)| own.contains(&program_of(entry)))
        .or_else(|| entries.iter().next());
    let nothing = DesktopEntry::new();
    let entry = main.map_or(&nothing, |(_, entry)| entry);

    let command = [program_of(entry), &facts.command, id]
        .into_iter()
        .find(|name| programs.iter().any(|program| program == name))
        .unwrap_or(first);
    let kinds: Vec<&str> = field(entry, "Categories").split(';').collect();
    let category = KNOWN.iter().find(|(theirs, _)| kinds.contains(theirs));
    let category = match (main, category) {
        (None, _) => "Terminal",
        (_, Some((_, ours))) => ours,
        _ => "Other",
    };
    let summary = [&facts.summary, field(entry, "Comment"), "From nixpkgs"]
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or_default();
    let name = Some(field(entry, "Name")).filter(|name| !name.is_empty());
    let name = name.unwrap_or_else(|| attribute.rsplit('.').next().unwrap_or(attribute));
    let icon = Some(field(entry, "Icon"));
    let icon = icon.filter(|icon| is_match(regex!(r"\A[A-Za-z0-9._-]*\z"), icon));

    let mut info = empty_info(attribute);
    for (field, value) in [
        ("name", first_chars(name, 40)),
        ("summary", &shorten_summary(summary)),
        ("category", category),
        ("kind", if main.is_some() { "gui" } else { "cli" }),
        ("command", command),
        ("icon", icon.unwrap_or_default()),
    ] {
        info.insert(field.into(), json!(value));
    }
    if entries.len() > 1
        && let Some((file, _)) = main
    {
        info.insert("desktopFile".into(), json!(file));
    }
    Ok(info)
}

/// An app.json that says nothing yet, in the order of its fields.
pub fn empty_info(attribute: &str) -> Map<String, Value> {
    let info = json!({
        "name": attribute.rsplit('.').next(),
        "summary": "",
        "category": "Other",
        "kind": "cli",
        "command": "",
        "icon": "",
        "type": "nixpkgs",
        "attribute": attribute,
        "presets": [],
        "folders": [],
        "configDir": "",
        "dataDirs": [],
    });
    match info {
        Value::Object(info) => info,
        _ => Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::json as js;

    fn read(files: &[(&str, &str)]) -> Result<Value> {
        let folder = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let file = folder.path().join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let facts = Facts {
            version: "1".into(),
            summary: "Does things.".into(),
            command: "tl".into(),
            ..Facts::default()
        };
        read_info(folder.path(), "tool", "tool", &facts).map(Value::Object)
    }

    fn some(info: &Value, names: &[&str]) -> Vec<String> {
        names
            .iter()
            .map(|name| js::text(info, name).to_owned())
            .collect()
    }

    const ENTRY: &str = "[Desktop Entry]\nType=Application\nName=The Tool\nExec=env A=b /nix/store/x/bin/tl %U\nIcon=tool\nComment=\nCategories=Qt;Network;Utility;\n[Desktop Action new]\nName=New\nExec=wrong\n";

    #[test]
    fn a_terminal_program() {
        let info = read(&[("bin/other", ""), ("bin/tl", "")]).unwrap();
        assert_eq!(
            some(&info, &["kind", "command", "category", "summary", "type"]),
            ["cli", "tl", "Terminal", "Does things", "nixpkgs"]
        );
    }

    #[test]
    fn a_window() {
        let info = read(&[
            ("bin/tl", ""),
            ("bin/extra", ""),
            ("share/applications/tool.desktop", ENTRY),
            (
                "share/applications/hidden.desktop",
                "[Desktop Entry]\nNoDisplay=true\nExec=extra\n",
            ),
        ])
        .unwrap();
        assert_eq!(
            some(&info, &["name", "kind", "command", "icon", "category"]),
            ["The Tool", "gui", "tl", "tool", "Internet"]
        );
        assert!(info.get("desktopFile").is_none());

        let info = read(&[
            ("bin/tl", ""),
            ("bin/extra", ""),
            (
                "share/applications/a.desktop",
                "[Desktop Entry]\nExec=extra\nName=Extra\n",
            ),
            ("share/applications/b.desktop", ENTRY),
        ])
        .unwrap();
        assert_eq!(
            some(&info, &["name", "desktopFile"]),
            ["The Tool", "b.desktop"]
        );
    }

    #[test]
    fn a_library_is_refused() {
        let error = read(&[("lib/x.so", "")]).unwrap_err();
        assert!(error.to_string().contains("no program"));
    }

    #[test]
    fn long_summaries() {
        assert_eq!(shorten_summary("Two  words."), "Two words");
        let long = shorten_summary(&"word ".repeat(30));
        assert!(long.ends_with("word…") && long.chars().count() <= 78);
    }
}
