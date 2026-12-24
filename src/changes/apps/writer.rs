//! What adding, installing and repairing an app share.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::changes::apps::answer::{ClaimedFolders, check_answer, fill_prompt, shorten_log};
use crate::changes::apps::release::FoundRelease;
use crate::changes::changer::Changer;
use crate::config::paths::{self, CONFIGURATION};
use crate::config::registry;
use crate::config::settings::SETTINGS;
use crate::structures::{
    AppSettings, CATEGORIES, Event, FOLDERS, Grants, LEFT_OUT_OF_TRIAL, PRESETS, PackageAnswer,
    describe_reach,
};
use crate::utils::{
    Error, Result, first_chars, json as js, last_chars, process, read_json, resolve, unique,
};

pub const ATTEMPTS: usize = 5;

/// The strongest model does the attempts after these.
pub const EASY_ATTEMPTS: usize = 2;

const SYSTEM: &str = include_str!("../../../assets/prompts/package.md");

/// The parts of an app that a repair or a new package builds.
pub const ALL_PARTS: [&str; 4] = ["package", "installed", "check", "trial"];

/// Those of an app whose package is known to work.
pub const SANDBOX_PARTS: [&str; 2] = ["installed", "trial"];

fn schema() -> Value {
    let (text, texts) = (
        json!({"type": "string"}),
        json!({"type": "array", "items": {"type": "string"}}),
    );
    let presets = PRESETS.map(|(name, _)| name);
    let fields = json!({
        "possible": {"type": "boolean"},
        "reason": text,
        "name": text,
        "summary": text,
        "category": {"type": "string", "enum": CATEGORIES},
        "kind": {"type": "string", "enum": ["gui", "cli"]},
        "command": text,
        "icon": text,
        "presets": {"type": "array", "items": {"type": "string", "enum": presets}},
        "folders": {"type": "array", "items": {"type": "string", "enum": FOLDERS}},
        "configDir": text,
        "dataDirs": texts,
        "note": text,
        "package": {"type": "string", "description": "The whole of package.nix"},
    });
    object_schema(&fields)
}

/// A schema whose fields are all required.
pub fn object_schema(fields: &Value) -> Value {
    let names: Vec<&String> = fields.as_object().into_iter().flat_map(Map::keys).collect();
    json!({"type": "object", "additionalProperties": false, "required": names, "properties": fields})
}

/// What an app did when it was started once on a hidden screen (src/tools/trial).
#[derive(Debug, Clone, Default)]
struct Trial {
    tried: bool,
    window: bool,
    exit: Option<i64>,
    log: String,
}

impl From<&Value> for Trial {
    fn from(result: &Value) -> Self {
        Self {
            tried: js::flag(result, "tried", false),
            window: js::flag(result, "window", false),
            exit: result["exit"].as_i64(),
            log: js::text(result, "log").into(),
        }
    }
}

/// Writes one app into the copy of the checkout, and tries it.
pub struct PackageWriter<'a> {
    pub changer: &'a mut Changer,
    pub tree: &'a Path,
    pub work: &'a Path,
    pub id: String,
    pub info: Map<String, Value>,
    trial: Option<Trial>,
}

impl<'a> PackageWriter<'a> {
    pub fn new(
        changer: &'a mut Changer,
        tree: &'a Path,
        work: &'a Path,
        id: String,
        info: Map<String, Value>,
    ) -> Self {
        Self {
            changer,
            tree,
            work,
            id,
            info,
            trial: None,
        }
    }

    fn text(&self, name: &str) -> &str {
        self.info
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    pub fn name(&self) -> &str {
        self.text("name")
    }

    pub fn grants(&self) -> Grants {
        Grants::from(&Value::Object(self.info.clone()))
    }

    /// Whether it gets a sandbox if it opens windows.
    pub fn wants_sandbox(&self) -> bool {
        let wanted = self.info.get("sandbox").and_then(Value::as_bool);
        wanted.unwrap_or(true)
    }

    pub fn is_sandboxed(&self) -> bool {
        self.text("kind") == "gui" && self.wants_sandbox()
    }

    pub fn require_sandbox(&self, name: &str, verb: &str) -> Result<()> {
        if SETTINGS.sandbox {
            return Ok(());
        }
        Err(Error::new(format!(
            "{name} opens windows, and your configuration has no sandbox for such apps (addedApps.sandbox); nothing was changed. It can be {verb} without one, if you trust it"
        )))
    }

    fn attribute(&self, part: &str) -> String {
        format!(
            "{}.config.system.build.addedApps.\"{}\".{part}",
            *CONFIGURATION, self.id
        )
    }

    pub fn write_info(&mut self) -> Result<()> {
        let file = format!("{}/{}/app.json", registry::added_folder(), self.id);
        let text = js::to_pretty(&self.info);
        self.changer.write(self.tree, &file, Some(&text))
    }

    pub fn write_package(&mut self, package: &str) -> Result<()> {
        let file = format!("{}/{}/package.nix", registry::added_folder(), self.id);
        let text = format!("{}\n", package.trim_end());
        self.changer.write(self.tree, &file, Some(&text))
    }

    /// What the release file holds.
    pub fn inspect(&self) -> Result<String> {
        let link = self.work.join("contents");
        let attributes = vec![self.attribute("inspect")];
        let (worked, log) = self.changer.build(self.tree, &link, attributes)?;
        if !worked {
            return Err(Error::with_details(
                "The release file could not be opened",
                last_chars(&log, 6000),
            ));
        }
        Ok(process::lossy(std::fs::read(link)?))
    }

    /// All the assistant is told.
    pub fn describe(&self, found: &FoundRelease, contents: &str) -> String {
        let about = &found.about;
        let or = |text: &str, otherwise: &str| -> String {
            if text.is_empty() { otherwise } else { text }.into()
        };
        [
            format!("id: {}", self.id),
            format!("project: https://github.com/{}", found.repo),
            format!("version: {}", found.version),
            format!(
                "release file: {}",
                found.asset.replace("{v}", &found.version)
            ),
            format!(
                "description: {}",
                or(js::text(about, "description"), "none")
            ),
            format!(
                "license: {}",
                or(js::text(&about["license"], "spdx_id"), "unknown")
            ),
            format!("language: {}", or(js::text(about, "language"), "unknown")),
            format!(
                "topics: {}",
                or(&js::texts(about, "topics").join(", "), "none")
            ),
            String::new(),
            "===== What the release file holds =====".into(),
            first_chars(contents, 60_000).into(),
            String::new(),
            "===== README (beginning) =====".into(),
            first_chars(&found.readme, 12_000).into(),
        ]
        .join("\n")
    }

    /// Build parts of the app; whether that worked, and the log.
    pub fn build(&self, parts: &[&str]) -> Result<(bool, String)> {
        for old in std::fs::read_dir(self.work)?.flatten() {
            if old.file_name().to_string_lossy().starts_with("app") {
                std::fs::remove_file(old.path())?;
            }
        }
        let attributes = parts.iter().map(|part| self.attribute(part)).collect();
        self.changer
            .build(self.tree, &self.work.join("app"), attributes)
    }

    /// Start a windowed app in its own sandbox on a hidden screen; what went
    /// wrong. `parts`: what was built, the trial being the last.
    pub fn start_once(&mut self, parts: &[&str]) -> Option<String> {
        self.trial = None;
        if !self.is_sandboxed() {
            return None;
        }
        // Nix numbers the links of several results: app, app-1, app-2 …
        let link = self.work.join(format!("app-{}", parts.len() - 1));
        let mut command = std::process::Command::new(resolve(&link));
        command.current_dir(self.work);
        // A trial that fails says nothing about the app.
        let result = self.changer.updater.query(&mut command, "the trial failed");
        let result: Value = serde_json::from_str(&result.ok()?).ok()?;
        let trial = self.trial.insert(Trial::from(&result));
        if !trial.tried || trial.window {
            return None;
        }
        let exit = trial.exit?;
        let output = last_chars(&trial.log, 5000).to_owned();
        let mut left_out = self.grants().presets;
        left_out.retain(|name| LEFT_OUT_OF_TRIAL.contains(&name.as_str()));
        let left_out = if left_out.is_empty() {
            String::new()
        } else {
            format!(
                "; {} was switched off for this trial only, so ignore complaints about that",
                left_out.join(", ")
            )
        };
        Some(format!(
            "It builds and starts outside, but inside its real sandbox it ended with exit code {exit} without opening a window. \
             Usually a preset, a library or a program on its PATH is missing. The home folder was empty and there was no D-Bus service but the portals{left_out}. Its output:\n{output}"
        ))
    }

    pub fn trial_log(&self) -> &str {
        self.trial.as_ref().map_or("", |trial| &trial.log)
    }

    /// For the user: what the trial could not show.
    pub fn trial_text(&self) -> Option<String> {
        let text = match self.trial.as_ref()? {
            trial if trial.window => "It opened its window in a hidden trial.",
            Trial { tried: false, .. } => "It could not be tried in its sandbox.",
            Trial { exit: None, .. } => {
                "It started in a hidden trial but showed no window. That is normal for tray apps."
            }
            _ => "In a hidden trial it closed again without a window.",
        };
        Some(text.into())
    }

    /// Have the package written until it builds and its program starts.
    /// `previous`: an answer to correct, and what is wrong with it.
    pub fn write_with_ai(
        &mut self,
        repo: &str,
        version: &str,
        facts: &str,
        previous: Option<(PackageAnswer, String)>,
    ) -> Result<PackageAnswer> {
        let claimed = ClaimedFolders::find(self.tree);
        let used = self.used_folders();
        let is_taken =
            |folder: &str| claimed.has(folder) || used.iter().any(|other| other == folder);
        let (system, schema) = (fill_prompt(SYSTEM), schema());
        let mut previous = previous;
        for attempt in 0..ATTEMPTS {
            let step = Some((attempt + 1, ATTEMPTS));
            self.changer.emit(Event::Thinking(step));
            let prompt = match &previous {
                None => facts.to_owned(),
                Some((answer, problem)) => correction_prompt(facts, answer, problem),
            };
            let hard = attempt >= EASY_ATTEMPTS;
            let answer = self
                .changer
                .think(self.work, &system, &prompt, &schema, hard)?;
            let mut answer: PackageAnswer = serde_json::from_value(answer).map_err(|error| {
                Error::with_details("The assistant's answer cannot be used", error.to_string())
            })?;
            if !answer.possible {
                return Err(Error::new(format!(
                    "{repo} does not work here: {}",
                    answer.reason
                )));
            }
            self.changer.emit(Event::Trying(step));
            let sandboxed = self.wants_sandbox();
            let problem = match check_answer(&answer, sandboxed, &self.id, version, &is_taken) {
                Err(problem) => Some(problem),
                Ok(()) => self.try_answer(&mut answer)?,
            };
            let Some(problem) = problem else {
                return Ok(answer);
            };
            self.changer.tell_problem(&problem);
            previous = Some((answer, problem));
        }
        let name = if self.name().is_empty() {
            repo
        } else {
            self.name()
        };
        let assistant = self.changer.need_assistant()?.assistant.name();
        Err(Error::with_details(
            format!(
                "{assistant} could not get {name} to work in {ATTEMPTS} tries; nothing was changed. Another assistant, a stronger model or more effort can help"
            ),
            previous.map_or(String::new(), |(_, problem)| problem),
        ))
    }

    /// Build and start what an answer describes; what went wrong.
    fn try_answer(&mut self, answer: &mut PackageAnswer) -> Result<Option<String>> {
        if answer.settings.is_gui() && self.wants_sandbox() {
            self.require_sandbox(&answer.settings.name, "added")?;
        }
        let settings = &mut answer.settings;
        // The assistant does not know the permissions of the user's own sandbox.
        for name in self.grants().presets {
            if SETTINGS.permission(&name).is_some() && !settings.presets.contains(&name) {
                settings.presets.push(name);
            }
        }
        for text in [
            &mut settings.name,
            &mut settings.summary,
            &mut settings.command,
            &mut settings.icon,
            &mut settings.config_dir,
        ] {
            *text = text.trim().to_owned();
        }
        for names in [
            &mut settings.presets,
            &mut settings.folders,
            &mut settings.data_dirs,
        ] {
            *names = unique(std::mem::take(names));
        }
        settings.write_to(&mut self.info);
        self.write_info()?;
        self.write_package(&answer.package)?;
        let (worked, log) = self.build(&ALL_PARTS)?;
        Ok(if worked {
            self.start_once(&ALL_PARTS)
        } else {
            Some(shorten_log(&log))
        })
    }

    /// Home folders of the other added apps.
    fn used_folders(&self) -> Vec<String> {
        let folder = self.tree.join(registry::added_folder());
        std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy() != self.id)
            .filter_map(|entry| read_json(&entry.path().join("app.json")).ok())
            .filter_map(|info| serde_json::from_value::<AppSettings>(info).ok())
            .flat_map(|settings| settings.own_folders())
            .collect()
    }
}

fn correction_prompt(facts: &str, answer: &PackageAnswer, problem: &str) -> String {
    let settings = PackageAnswer {
        package: "(below)".into(),
        ..answer.clone()
    };
    format!(
        "{facts}\n\n===== Your previous answer =====\n{}\n\n{}\n\n===== What went wrong with it =====\n{problem}\n\nFind the cause and give the whole corrected answer.",
        js::to_pretty(&settings).trim_end(),
        answer.package
    )
}

/// Two packages with the same command would hide one another.
pub fn check_commands(commands: &[String], name: &str) -> Result<()> {
    let user = paths::home();
    let user = user.file_name().unwrap_or_default().to_string_lossy();
    let path = format!("/run/current-system/sw/bin:/etc/profiles/per-user/{user}/bin");
    for command in commands {
        if let Some(existing) = process::which_in(command, &path) {
            return Err(Error::new(format!(
                "You already have a command called {command} ({}), so {name} was not added",
                resolve(&existing).display()
            )));
        }
    }
    Ok(())
}

/// The programs of a package.
pub fn list_commands(package: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(package.join("bin"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    found.sort();
    found
}

/// For the user: what an app can reach.
pub fn reach_text(settings: &AppSettings, sandboxed: bool) -> String {
    if !sandboxed {
        let what = if settings.is_gui() {
            "It opens windows".into()
        } else {
            format!("It is a terminal program ({})", settings.command)
        };
        return format!(
            "{what} and runs without a sandbox, so it can read your files. Add it only if you trust the project."
        );
    }
    let reach = describe_reach(&settings.grants());
    if reach.is_empty() {
        "It runs in a sandbox. It gets no internet, sound or folders of yours.".into()
    } else {
        format!("It runs in a sandbox. It can use: {}.", reach.join(", "))
    }
}

/// What a proposal lists of packages that came or went against the plan.
pub fn describe_changes(lost: &[String], gained: &[String]) -> String {
    let lost = lost.iter().map(|name| format!("removed: {name}"));
    let gained = gained.iter().map(|name| format!("added: {name}"));
    lost.chain(gained).collect::<Vec<_>>().join("\n")
}
