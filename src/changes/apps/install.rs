//! Install an app from nixpkgs.
//!
//! Only its app.json is written: the package and its new versions come with the
//! system's nixpkgs. A terminal program needs nothing else. For one with
//! windows, Claude or Codex proposes what it may use; without either, it gets
//! the usual permissions, which the user can change afterwards.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::changes::apps::answer::{ClaimedFolders, check_settings, fill_prompt};
use crate::changes::apps::info::{Facts, empty_info, read_desktop_entries, read_info};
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
use crate::utils::{Error, Result, captures, first_chars, is_match, json as js, last_chars, regex};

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

    #[test]
    fn only_names_of_packages() {
        for name in ["a b", "x;y", "../x", "", "a\"b"] {
            assert!(!is_attribute(name), "{name}");
        }
        assert!(is_attribute("kdePackages.kate"));
    }
}
