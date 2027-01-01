//! Add an app from its GitHub page.
//!
//! The release file is found, downloaded and looked into here. Claude or Codex
//! only writes the package from those facts; its answer is checked, built, and
//! the program is started once inside the build sandbox. Errors go back to it
//! for another try. Nothing it writes runs outside a build before the user
//! agrees.

use std::path::Path;
use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::changes::apps::release::{FoundRelease, app_id, find_release};
use crate::changes::apps::update::other_changes;
use crate::changes::apps::writer::{
    PackageWriter, check_commands, describe_changes, list_commands, reach_text,
};
use crate::changes::changer::{Change, Changer};
use crate::changes::pins;
use crate::changes::updater::Updater;
use crate::config::registry;
use crate::structures::{
    App, AssistantChoice, ChangeResult, Confirm, Event, HistoryEntry, HistoryKind, PackageAnswer,
    Proposal, diff_listings,
};
use crate::utils::platform::{SYSTEM, X86_64};
use crate::utils::{Error, Result, first_chars, thousands};

pub struct Adder {
    pub link: String,
    /// Whether it gets one if it opens windows.
    pub sandbox: bool,
    pub assistant: Option<AssistantChoice>,
}

fn draft(found: &FoundRelease, id: &str, sandbox: bool) -> Map<String, Value> {
    let info = json!({
        "name": found.project(),
        "summary": "",
        "category": "Other",
        "kind": "cli",
        "command": id,
        "icon": "",
        "repo": found.repo,
        "tag": found.tag,
        "pattern": found.pattern,
        "listTags": found.list_tags,
        "presets": [],
        "folders": [],
        "configDir": "",
        "dataDirs": [],
    });
    let Value::Object(mut info) = info else {
        return Map::new();
    };
    // Its package.nix is written for this computer and tried on it, so only for it.
    if SYSTEM == X86_64 {
        info.insert("asset".into(), json!(found.asset));
    } else {
        info.insert("assets".into(), json!({SYSTEM: found.asset}));
    }
    if !sandbox {
        info.insert("sandbox".into(), json!(false));
    }
    info
}

fn check_unknown(found: &FoundRelease, id: &str, tree: &Path) -> Result<()> {
    let repo = found.repo.to_lowercase();
    let same = registry::apps()
        .into_iter()
        .find(|app| app.id == id || app.repo.to_lowercase() == repo);
    if same.as_ref().is_some_and(|app| !app.hidden) || pins::read_pins(tree)?.contains_key(id) {
        let name = same.map_or_else(|| id.to_owned(), |app| app.name.clone());
        return Err(Error::new(format!(
            "{name} is already in your configuration"
        )));
    }
    // Before anything is spent on it.
    check_commands(&[id.into()], found.project())
}

impl Change for Adder {
    fn run(self: Box<Self>, updater: Arc<Updater>, confirm: Confirm) -> Result<ChangeResult> {
        let mut changer = Changer::new(updater, self.assistant.clone(), confirm);
        changer.run(|changer, tree, work, before| {
            changer.need_assistant()?;
            let updater = changer.updater.clone();
            changer.emit(Event::Finding);
            let found = find_release(&self.link)?;
            updater.check()?;
            let id = app_id(found.project());
            registry::register(&updater.repo);
            check_unknown(&found, &id, tree)?;

            let info = draft(&found, &id, self.sandbox);
            let app = Arc::new(App::from_added(&id, &Value::Object(info.clone()))?);
            let title = format!("{} {}", found.project(), found.version);
            changer.emit(Event::Found(title));
            let release = app.resolve(&found.version).and_then(|release| {
                let control = &updater.control;
                updater
                    .machine
                    .download(&updater, &app, &release, control)?;
                Ok(release)
            });
            let release = release.map_err(|error| match error {
                Error::Cancelled => error,
                _ => Error::new(format!("The release could not be downloaded: {error}")),
            })?;
            changer.pins = vec![(app, Some(release.pin))];
            pins::write_pins(tree, &changer.pins)?;

            let mut writer = PackageWriter::new(changer, tree, work, id.clone(), info);
            writer.write_info()?;
            writer.write_package("{ }: { }")?;
            writer.changer.emit(Event::Inspecting);
            let facts = writer.describe(&found, &writer.inspect()?);
            let answer = writer.write_with_ai(&found.repo, &found.version, &facts, None)?;
            let trial = writer.trial_text();
            let settings = &answer.settings;
            if !(settings.is_gui() && self.sandbox) {
                check_commands(&list_commands(&work.join("app")), &settings.name)?;
            }

            changer.emit(Event::Proving);
            let listing = before.listing()?;
            let (lost, mut gained) = diff_listings(&listing, &changer.listing(tree)?);
            if !lost.is_empty() || gained != [id.clone()] {
                gained.retain(|name| *name != id);
                return Err(Error::with_details(
                    "Adding it would change other apps as well, so it was stopped",
                    describe_changes(&lost, &gained),
                ));
            }
            let propose = |changer: &Changer, system: &Path| {
                let diff = changer.updater.machine.diff(system);
                self.propose(&found, &answer, &id, trial.clone(), &diff)
            };
            let event = HistoryEntry::about(HistoryKind::Add, &settings.name, &found.version);
            let next_boot = changer.finish(tree, work, &listing, &propose, event)?;
            registry::register(&changer.updater.repo);
            Ok(ChangeResult::Added {
                name: settings.name.clone(),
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

impl Adder {
    fn propose(
        &self,
        found: &FoundRelease,
        answer: &PackageAnswer,
        id: &str,
        trial: Option<String>,
        diff: &str,
    ) -> Proposal {
        let settings = &answer.settings;
        let stars = found.about["stargazers_count"].as_u64().unwrap_or(0);
        let mut text = vec![format!(
            "{}. Version {}, from github.com/{} ({} stars).",
            settings.summary,
            found.version,
            found.repo,
            thousands(stars)
        )];
        let sandboxed = settings.is_gui() && self.sandbox;
        text.extend(trial.filter(|_| sandboxed));
        text.push(reach_text(settings, sandboxed));
        let note = first_chars(answer.note.trim(), 400);
        if !note.is_empty() {
            text.push(note.into());
        }
        let mut others = other_changes(diff, &[]);
        others.retain(|change| {
            let own = change
                .strip_prefix(id)
                .is_some_and(|rest| rest.starts_with(['-', ':']));
            !own && change.ends_with("removed")
        });
        others.truncate(8);
        if !others.is_empty() {
            text.push(format!("This also removes: {}.", others.join(", ")));
        }

        let or_none = |names: &[String]| {
            if names.is_empty() {
                "none".into()
            } else {
                names.join(", ")
            }
        };
        let presets = if sandboxed {
            or_none(&settings.presets)
        } else {
            "no sandbox".into()
        };
        let details = format!(
            "{}\n\nPresets: {presets}\nKept folders: {}",
            answer.package.trim_end(),
            or_none(&settings.own_folders())
        );
        let writer = self.assistant.as_ref();
        let writer = writer.map_or("the assistant", |chosen| chosen.assistant.name());
        Proposal::new(
            format!("Add {}?", settings.name),
            &text,
            "Add",
            (&format!("Written by {writer}"), details),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::apps::answer::tests::answer;
    use crate::structures::Assistant;

    #[test]
    fn the_user_is_told_about_the_sandbox() {
        let found = FoundRelease {
            repo: "a/b".into(),
            version: "1".into(),
            about: json!({"stargazers_count": 1234}),
            ..FoundRelease::default()
        };
        for (sandbox, kind, told) in [
            (true, "gui", "It runs in a sandbox"),
            (false, "gui", "opens windows and runs without a sandbox"),
            (
                true,
                "cli",
                "terminal program (hex-tool) and runs without a sandbox",
            ),
        ] {
            let adder = Adder {
                link: "a/b".into(),
                sandbox,
                assistant: Some(AssistantChoice {
                    assistant: Assistant::Codex,
                    model: String::new(),
                    effort: String::new(),
                }),
            };
            let mut answer = answer();
            answer.settings.kind = kind.into();
            let diff = "[R.]  #1  hex-tool  1\n[R.]  #2  other  2";
            let proposal = adder.propose(&found, &answer, "hex-tool", None, diff);
            assert!(proposal.text.contains(told), "{}", proposal.text);
            assert!(proposal.text.contains("(1,234 stars)"));
            assert!(
                proposal
                    .text
                    .ends_with("This also removes: other: removed.")
            );
            assert_eq!(proposal.details.0, "Written by Codex");
            assert!(
                proposal
                    .details
                    .1
                    .ends_with("Kept folders: .config/hex-tool")
            );
        }
    }
}
