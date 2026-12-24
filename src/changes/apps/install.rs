//! Install an app from nixpkgs.
//!
//! Only its app.json is written: the package and its new versions come with the
//! system's nixpkgs. A terminal program needs nothing else. For one with
//! windows, Claude or Codex proposes what it may use; without either, it gets
//! the usual permissions, which the user can change afterwards.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::changes::apps::answer::{ClaimedFolders, check_settings, fill_prompt};
use crate::changes::apps::release::app_id;
use crate::changes::apps::writer::{
    ATTEMPTS, EASY_ATTEMPTS, PackageWriter, SANDBOX_PARTS, check_commands, describe_changes,
    list_commands, object_schema, reach_text,
};
use crate::changes::changer::{Change, Changer};
use crate::changes::updater::Updater;
use crate::config::paths::CONFIGURATION;
use crate::config::registry;
use crate::structures::{
    AppSettings, AssistantChoice, CATEGORIES, ChangeResult, Confirm, Event, FOLDERS, HistoryEntry,
    HistoryKind, PRESETS, Proposal, diff_listings,
};
use crate::utils::{
    Error, Result, captures, collapse_whitespace, find_all, first_chars, group, is_match,
    json as js, last_chars, process, regex,
};

const SYSTEM: &str = include_str!("../../../assets/prompts/permissions.md");

const DESCRIBE: &str = r#"package: {
  path = package.outPath;
  version = package.version or "";
  summary = package.meta.description or "";
  homepage = let page = package.meta.homepage or ""; in if builtins.isList page then builtins.head page else page;
  command = package.meta.mainProgram or "";
}"#;

/// Without an assistant.
const USUAL: [&str; 6] = [
    "wayland",
    "gpu",
    "audio",
    "network",
    "portals",
    "notifications",
];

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
struct Facts {
    path: String,
    version: String,
    summary: String,
    homepage: String,
    command: String,
}

/// What an assistant answers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PermissionAnswer {
    presets: Vec<String>,
    folders: Vec<String>,
    config_dir: String,
    data_dirs: Vec<String>,
    category: String,
    note: String,
}

fn schema() -> Value {
    let presets = PRESETS.map(|(name, _)| name);
    object_schema(&json!({
        "presets": {"type": "array", "items": {"type": "string", "enum": presets}},
        "folders": {"type": "array", "items": {"type": "string", "enum": FOLDERS}},
        "configDir": {"type": "string"},
        "dataDirs": {"type": "array", "items": {"type": "string"}},
        "category": {"type": "string", "enum": CATEGORIES},
        "note": {"type": "string"},
    }))
}

fn is_attribute(name: &str) -> bool {
    is_match(
        regex!(r"\A[A-Za-z_][A-Za-z0-9_'+-]*(?:\.[A-Za-z_][A-Za-z0-9_'+-]*)*\z"),
        name,
    )
}

/// The fields of a desktop entry.
type DesktopEntry = BTreeMap<String, String>;

/// The entries that a menu shows, by file name.
fn read_desktop_entries(package: &Path) -> BTreeMap<String, DesktopEntry> {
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
fn read_info(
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
fn empty_info(attribute: &str) -> Map<String, Value> {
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

pub struct Installer {
    pub attribute: String,
    /// Whether it gets one if it opens windows.
    pub sandbox: bool,
    pub assistant: Option<AssistantChoice>,
}

impl Change for Installer {
    fn run(self: Box<Self>, updater: Arc<Updater>, confirm: Confirm) -> Result<ChangeResult> {
        let attribute = self.attribute.trim().to_owned();
        let mut changer = Changer::new(updater, self.assistant.clone(), confirm);
        changer.run(|changer, tree, work, before| {
            changer.emit(Event::Finding);
            let id = check_attribute(&changer.updater, &attribute, tree)?;
            let short = attribute.rsplit('.').next().unwrap_or(&attribute);

            let draft = empty_info(&attribute);
            let mut writer = PackageWriter::new(changer, tree, work, id.clone(), draft);
            writer.write_info()?;
            let facts = ask_nix(&writer.changer.updater, tree, &id, &attribute)?;
            let title = format!("{short} {}", facts.version);
            writer.changer.emit(Event::Found(title));

            writer.changer.emit(Event::Inspecting);
            let (worked, log) = writer.build(&["package"])?;
            if !worked {
                return Err(Error::with_details(
                    format!("{short} could not be downloaded or built; nothing was changed"),
                    last_chars(&log, 6000),
                ));
            }
            let package = PathBuf::from(&facts.path);
            writer.info = read_info(&package, &id, &attribute, &facts)?;
            let name = writer.name().to_owned();
            if !self.sandbox && js::text(&json!(writer.info), "kind") == "gui" {
                writer.info.insert("sandbox".into(), json!(false));
            }
            let (sandboxed, mut note) = (writer.is_sandboxed(), String::new());
            if sandboxed {
                writer.require_sandbox(&name, "installed")?;
                note = find_permissions(&mut writer, &facts, &package)?;
            } else {
                check_commands(&list_commands(&package), &name)?;
                writer.write_info()?;
            }
            let trial = writer.trial_text().filter(|_| sandboxed);
            let settings: AppSettings = serde_json::from_value(json!(writer.info))
                .map_err(|error| Error::new(error.to_string()))?;

            changer.emit(Event::Proving);
            let listing = before.listing()?;
            let (lost, gained) = diff_listings(&listing, &changer.listing(tree)?);
            if lost.is_empty() && gained.is_empty() {
                return Err(Error::new(format!(
                    "Your configuration already installs {short} somewhere else"
                )));
            }
            if !lost.is_empty() || gained.len() != 1 {
                return Err(Error::with_details(
                    "Installing it would change other apps as well, so it was stopped",
                    describe_changes(&lost, &gained),
                ));
            }

            let propose = |changer: &Changer, _: &Path| {
                let mut text = vec![format!(
                    "{}. Version {}, from nixpkgs. New versions come with system updates.",
                    settings.summary, facts.version
                )];
                text.extend(trial.clone());
                text.push(reach_text(&settings, sandboxed));
                if !note.is_empty() {
                    text.push(note.clone());
                }
                Proposal::new(
                    format!("Install {name}?"),
                    &text,
                    "Install",
                    ("What changes", changer.shown()),
                )
            };
            let event = HistoryEntry::about(HistoryKind::Add, &name, &facts.version);
            let next_boot = changer.finish(tree, work, &listing, &propose, event)?;
            registry::register(&changer.updater.repo);
            Ok(ChangeResult::Added {
                name: name.clone(),
                command: if settings.is_gui() {
                    String::new()
                } else {
                    settings.command.clone()
                },
                next_boot,
            })
        })
    }
}

/// Its folder in added-apps, when it can be installed.
fn check_attribute(updater: &Updater, attribute: &str, tree: &Path) -> Result<String> {
    if !is_attribute(attribute) {
        return Err(Error::new(format!(
            "{attribute} is not the name of a package. Search for one with: nixbox search <words>"
        )));
    }
    let name = attribute.rsplit('.').next().unwrap_or(attribute);
    let id = app_id(name);
    registry::register(&updater.repo);
    let known = registry::find_attribute(attribute).or_else(|| registry::find_by_id(&id));
    if known.is_some() || tree.join(registry::added_folder()).join(&id).exists() {
        return Err(Error::new(format!(
            "{name} is already in your configuration"
        )));
    }
    Ok(id)
}

fn ask_nix(updater: &Updater, tree: &Path, id: &str, attribute: &str) -> Result<Facts> {
    let mut command = Command::new("nix");
    command
        .args(["eval", "--json"])
        .arg(format!(".#{}.pkgs.addedApps.\"{id}\"", *CONFIGURATION))
        .args(["--apply", DESCRIBE, "--no-update-lock-file"])
        .current_dir(tree);
    let message = format!("nixpkgs has no usable package {attribute}");
    let told = updater.query(&mut command, &message).map_err(|error| {
        let reason = [
            (
                "unfree",
                "is not free software, and your configuration does not allow that (nixpkgs.config.allowUnfree)",
            ),
            (
                "insecure",
                "has known security flaws, so nixpkgs refuses to install it",
            ),
            (
                "marked as broken",
                "is broken in your version of nixpkgs",
            ),
            (
                "is not available on the requested hostPlatform",
                "does not run on this computer",
            ),
        ]
        .into_iter()
        .find(|(word, _)| error.details().contains(word));
        match reason {
            Some((_, reason)) => {
                Error::with_details(format!("{attribute} {reason}"), error.details())
            }
            None => error,
        }
    })?;
    serde_json::from_str(&told).map_err(|error| Error::with_details(message, error.to_string()))
}

/// What the assistant is told about the package.
fn describe(writer: &PackageWriter, facts: &Facts, attribute: &str, package: &Path) -> String {
    let mut lines = vec![
        format!("package: {attribute}"),
        format!("name: {}", writer.name()),
        format!("version: {}", facts.version),
        format!("description: {}", facts.summary),
        format!("homepage: {}", facts.homepage),
        String::new(),
        "===== Desktop entries =====".into(),
    ];
    for (name, entry) in read_desktop_entries(package).iter().take(5) {
        lines.push(format!(
            "{name}: {}",
            first_chars(&js::to_line(entry), 1500)
        ));
    }
    let mut programs = list_commands(package);
    programs.truncate(80);
    lines.extend([
        String::new(),
        "===== Programs =====".into(),
        programs.join(", "),
    ]);
    lines.join("\n")
}

/// Find what it needs until it starts. Returns a note for the user.
fn find_permissions(writer: &mut PackageWriter, facts: &Facts, package: &Path) -> Result<String> {
    let info = json!(writer.info);
    let command = js::text(&info, "command");
    let plain = captures(regex!(r"\A[A-Za-z0-9][A-Za-z0-9._+-]*\z"), command).is_some();
    let own = if plain { command } else { &writer.id }.to_owned();
    for (field, value) in [
        ("presets", json!(USUAL)),
        ("configDir", json!(own)),
        ("dataDirs", json!([format!(".local/share/{own}")])),
    ] {
        writer.info.insert(field.into(), value);
    }
    if writer.changer.assistant.is_none() {
        try_permissions(writer, None)?;
        return Ok("Its permissions are the usual ones. If something is missing, such as saved settings, change them on the app's page.".into());
    }

    let told = describe(writer, facts, js::text(&info, "attribute"), package);
    let (system, schema) = (fill_prompt(SYSTEM), schema());
    let claimed = ClaimedFolders::find(writer.tree);
    let mut previous: Option<(PermissionAnswer, String)> = None;
    for attempt in 0..ATTEMPTS {
        let step = Some((attempt + 1, ATTEMPTS));
        writer.changer.emit(Event::Thinking(step));
        let prompt = match &previous {
            None => told.clone(),
            Some((answer, problem)) => format!(
                "{told}\n\n===== Your previous answer =====\n{}\n\n===== What went wrong with it =====\n{problem}",
                js::to_line(answer)
            ),
        };
        let hard = attempt >= EASY_ATTEMPTS;
        let answer = writer
            .changer
            .think(writer.work, &system, &prompt, &schema, hard)?;
        let answer: PermissionAnswer = serde_json::from_value(answer).map_err(|error| {
            Error::with_details("The assistant's answer cannot be used", error.to_string())
        })?;
        let mut settings: AppSettings =
            serde_json::from_value(json!(writer.info)).unwrap_or_default();
        settings.presets.clone_from(&answer.presets);
        settings.folders.clone_from(&answer.folders);
        settings.config_dir.clone_from(&answer.config_dir);
        settings.data_dirs.clone_from(&answer.data_dirs);
        settings.category.clone_from(&answer.category);
        let is_taken = |folder: &str| claimed.has(folder);
        let problem = match check_settings(&settings, true, &writer.id, &is_taken) {
            Err(problem) => Some(problem),
            Ok(()) => {
                settings.write_to(&mut writer.info);
                try_permissions(writer, step)?
            }
        };
        let Some(problem) = problem else {
            return Ok(first_chars(answer.note.trim(), 400).into());
        };
        writer.changer.tell_problem(&problem);
        previous = Some((answer, problem));
    }
    Err(Error::with_details(
        format!(
            "{} did not start in its sandbox in {ATTEMPTS} tries; nothing was changed",
            writer.name()
        ),
        previous.map_or(String::new(), |(_, problem)| problem),
    ))
}

/// Start it once with the permissions it has now; what went wrong.
fn try_permissions(
    writer: &mut PackageWriter,
    step: Option<(usize, usize)>,
) -> Result<Option<String>> {
    writer.changer.emit(Event::Trying(step));
    writer.write_info()?;
    let (worked, log) = writer.build(&SANDBOX_PARTS)?;
    if !worked {
        return Err(Error::with_details(
            format!(
                "The sandbox for {} could not be built; nothing was changed",
                writer.name()
            ),
            last_chars(&log, 6000),
        ));
    }
    Ok(writer.start_once(&SANDBOX_PARTS))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn only_names_of_packages() {
        for name in ["a b", "x;y", "../x", "", "a\"b"] {
            assert!(!is_attribute(name), "{name}");
        }
        assert!(is_attribute("kdePackages.kate"));
    }

    #[test]
    fn long_summaries() {
        assert_eq!(shorten_summary("Two  words."), "Two words");
        let long = shorten_summary(&"word ".repeat(30));
        assert!(long.ends_with("word…") && long.chars().count() <= 78);
    }
}
