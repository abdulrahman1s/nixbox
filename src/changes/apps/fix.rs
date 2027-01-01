//! Repair an app that was added here, with the help of an assistant.

use std::sync::Arc;

use serde_json::Value;

use crate::changes::apps::answer::check_answer;
use crate::changes::apps::release::{FoundRelease, fetch_about, fetch_readme};
use crate::changes::apps::writer::ALL_PARTS;
use crate::changes::changer::{Change, Changer};
use crate::changes::permissions::edit::{conclude, open_app};
use crate::changes::pins;
use crate::changes::updater::Updater;
use crate::structures::{
    AppSettings, AssistantChoice, ChangeResult, Confirm, Event, Grants, PackageAnswer,
};
use crate::utils::platform::{SYSTEM, X86_64};
use crate::utils::{Error, Result, capitalize, first_chars, json as js, last_chars, read_file};

pub struct Fixer {
    pub id: String,
    /// What the user says is wrong. It can be empty when there are pictures.
    pub complaint: String,
    /// What it may use from now on, None for no change.
    pub grants: Option<Grants>,
    /// They show what is wrong.
    pub pictures: Vec<Vec<u8>>,
    pub assistant: Option<AssistantChoice>,
}

impl Fixer {
    /// The problem in the words of the user, for the assistant.
    fn describe_problem(&self, seen: &str) -> String {
        let mut told = Vec::new();
        let complaint = first_chars(self.complaint.trim(), 2000);
        if !complaint.is_empty() {
            told.push(complaint.to_owned());
        }
        if !self.pictures.is_empty() {
            told.push(format!(
                "The user attached {} picture(s), such as screenshots, that show the problem.",
                self.pictures.len()
            ));
        }
        format!(
            "The app is installed, but the user reports this problem:\n{}\n\n{seen}\n\nChange what fixes the user's problem, and as little else as possible.",
            told.join("\n\n")
        )
    }
}

/// What is known about the release of an app that is already here.
fn find_facts(info: &Value, version: &str) -> FoundRelease {
    let repo = js::text(info, "repo");
    let asset = if SYSTEM == X86_64 {
        js::text(info, "asset")
    } else {
        js::text(&info["assets"], SYSTEM)
    };
    let asset = Some(asset).filter(|asset| !asset.is_empty());
    let about = fetch_about(repo).unwrap_or_default();
    FoundRelease {
        repo: repo.into(),
        version: version.into(),
        tag: js::text(info, "tag").into(),
        asset: asset.unwrap_or("not on GitHub").into(),
        readme: if about.is_null() {
            String::new()
        } else {
            fetch_readme(repo)
        },
        about,
        ..FoundRelease::default()
    }
}

impl Change for Fixer {
    fn run(self: Box<Self>, updater: Arc<Updater>, confirm: Confirm) -> Result<ChangeResult> {
        let mut changer = Changer::new(updater, self.assistant.clone(), confirm);
        changer.pictures.clone_from(&self.pictures);
        changer.run(|changer, tree, work, before| {
            changer.emit(Event::Finding);
            let mut writer = open_app(changer, tree, work, &self.id)?;
            let old = writer.grants();
            if let Some(grants) = &self.grants {
                grants.write_to(&mut writer.info);
            }
            let info = Value::Object(writer.info.clone());
            let folder = tree.join(crate::config::registry::added_folder());
            let package = read_file(&folder.join(&self.id).join("package.nix"))?;
            let pins = pins::read_pins(tree)?;
            let version = pins.get(&self.id).map_or("", pins::pinned_version);
            let mut settings: AppSettings = serde_json::from_value(info.clone())
                .map_err(|error| Error::new(error.to_string()))?;
            if settings.category.is_empty() {
                settings.category = "Other".into();
            }
            let answer = PackageAnswer {
                possible: true,
                settings,
                package,
                ..PackageAnswer::default()
            };
            check_answer(&answer, writer.wants_sandbox(), &self.id, version, &|_| {
                false
            })
            .map_err(|problem| Error::new(capitalize(&problem)))?;
            answer.settings.write_to(&mut writer.info);
            writer.write_info()?;
            writer.write_package(&answer.package)?;

            writer.changer.need_assistant()?;
            writer.changer.emit(Event::Inspecting);
            let found = find_facts(&info, version);
            let facts = writer.describe(&found, &writer.inspect()?);
            writer.changer.emit(Event::Trying(None));
            let (worked, log) = writer.build(&ALL_PARTS)?;
            let seen = if worked {
                writer.start_once(&ALL_PARTS).unwrap_or_else(|| {
                    let log = last_chars(writer.trial_log(), 3000);
                    format!("In an automatic trial it started. Its output:\n{log}")
                })
            } else {
                log
            };
            let problem = self.describe_problem(&seen);
            let previous = Some((answer, problem));
            let answer = writer.write_with_ai(&found.repo, version, &facts, previous)?;
            let note = first_chars(answer.note.trim(), 400).to_owned();
            conclude(writer, before, &old, note)
        })
    }
}
