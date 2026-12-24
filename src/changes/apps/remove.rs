//! Remove an installed app by taking it out of the configuration.
//!
//! Most apps are one line in a list, and that line goes. Anything else (an
//! option, an expression, a group) is put to Claude or Codex, whose edit has to
//! pass the same proof: this app disappears and nothing else does.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::changes::apps::text::{
    Files, apply_edits, find_mentions, find_relevant_files, list_files, nix_path, remove_entry,
};
use crate::changes::apps::update::other_changes;
use crate::changes::changer::{self, Change, Changer};
use crate::changes::pins;
use crate::changes::updater::Updater;
use crate::config::{paths, registry};
use crate::nix::cleanup::{find_leftovers, find_lost_paths};
use crate::structures::{
    App, AssistantChoice, ChangeResult, Confirm, Event, HistoryEntry, HistoryKind,
    InstalledPackage, PackageListing, Proposal, Removed, diff_listings, plain_name,
};
use crate::utils::{
    Error, Result, human_size, json as js, last_chars, process, read_json, regex, resolve,
};

const ATTEMPTS: usize = 3;

const SYSTEM: &str = include_str!("../../../assets/prompts/remove.md");

fn schema() -> Value {
    json!({
        "type": "object", "additionalProperties": false, "required": ["possible", "reason", "edits"],
        "properties": {
            "possible": {"type": "boolean"},
            "reason": {"type": "string", "description": "One short plain sentence: why it cannot be removed, or what is removed"},
            "edits": {"type": "array", "items": {
                "type": "object", "additionalProperties": false, "required": ["file", "find", "replace"],
                "properties": {"file": {"type": "string"}, "find": {"type": "string"}, "replace": {"type": "string"}}}},
        },
    })
}

fn closure_size(path: &Path) -> u64 {
    let mut command = Command::new("nix");
    command
        .args([
            "path-info",
            "--extra-experimental-features",
            "nix-command",
            "--json",
            "--json-format",
            "1",
            "--closure-size",
        ])
        .arg(path);
    let done = process::run(&mut command).unwrap_or_default();
    let found: Value = serde_json::from_str(&done.out).unwrap_or_default();
    found
        .as_object()
        .and_then(|found| found.values().next()?["closureSize"].as_u64())
        .unwrap_or(0)
}

pub struct Remover {
    pub name: String,
    /// The store path, "" when only the name is known.
    pub path: String,
    pub assistant: Option<AssistantChoice>,
    home: PathBuf,
}

impl Remover {
    /// `name` and `path` as the Sizes page has them.
    pub fn new(name: &str, path: &str, assistant: Option<AssistantChoice>) -> Self {
        let name = regex!(r" \(\w+\)$").replace(name, "").into_owned();
        Self {
            name: plain_name(&name).into(),
            path: path.into(),
            assistant,
            home: paths::home(),
        }
    }
}

/// What is known about the app that goes.
struct Target<'a> {
    listing: &'a PackageListing,
    /// Of added-apps.
    id: Option<String>,
    /// All names it is installed under.
    names: BTreeSet<String>,
    entries: Vec<&'a InstalledPackage>,
}

impl Target<'_> {
    fn name(&self) -> &str {
        self.names
            .iter()
            .min_by_key(|name| name.len())
            .map_or("", String::as_str)
    }
}

fn find_target<'a>(listing: &'a PackageListing, name: &str, path: &str) -> Result<Target<'a>> {
    // One of added-apps can be installed under another name than its own.
    let asked = registry::find(name)
        .map(|app| app.id.clone())
        .filter(|id| listing.apps.contains_key(id));
    let id = listing
        .apps
        .iter()
        .find(|(_, installed)| {
            installed
                .as_deref()
                .is_some_and(|installed| !installed.is_empty() && installed == path)
        })
        .map(|(id, _)| id.clone())
        .or(asked);
    let installed = id.as_ref().and_then(|id| listing.apps[id].as_deref());
    if id.is_some() && installed.is_none() {
        return Err(Error::new(format!(
            "{name} is part of something else in your configuration, so it cannot be removed here"
        )));
    }
    let path = installed.unwrap_or(path);
    let mut names: BTreeSet<String> = listing
        .packages
        .iter()
        .filter(|entry| entry.path == path)
        .map(|entry| plain_name(&entry.name).to_owned())
        .collect();
    if names.is_empty() {
        names.extend(
            listing
                .packages
                .iter()
                .map(|entry| plain_name(&entry.name))
                .filter(|other| *other == name)
                .map(str::to_owned),
        );
    }
    if names.is_empty() {
        return Err(Error::new(format!(
            "Your configuration does not install anything called {name}"
        )));
    }
    Ok(Target {
        listing,
        id,
        entries: listing
            .packages
            .iter()
            .filter(|entry| names.contains(plain_name(&entry.name)))
            .collect(),
        names,
    })
}

impl Change for Remover {
    fn run(self: Box<Self>, updater: Arc<Updater>, confirm: Confirm) -> Result<ChangeResult> {
        let mut changer = Changer::new(updater, self.assistant.clone(), confirm);
        changer.run(|changer, tree, work, before| {
            let repo = changer.updater.repo.clone();
            registry::register(&repo);
            changer.emit(Event::Finding);
            let listing = before.listing()?;
            let found = find_target(&listing, &self.name, &self.path)?;
            let own = edit(changer, tree, work, &found)?;

            let profile = changer.updater.machine.profile();
            let propose = |changer: &Changer, system: &Path| {
                let freed = closure_size(&resolve(&profile)).saturating_sub(closure_size(system));
                let mut text = vec![
                    if freed > 1_000_000 {
                        format!("This frees {} once old system versions are cleaned up.", human_size(freed))
                    } else {
                        "It shares almost everything with other apps, so this frees almost no space.".into()
                    },
                    "Its settings and files in your home folder stay.".to_owned(),
                ];
                let mut others = other_changes(&changer.updater.machine.diff(system), &[]);
                others.retain(|change| !found.names.contains(plain_name(change.split(':').next().unwrap_or_default())));
                let mentions = find_mentions(tree, &found.names);
                if !mentions.is_empty() {
                    text.push(format!("These files still mention it, for example for a shortcut: {}.", mentions.join(", ")));
                }
                let more = if others.is_empty() { String::new() } else { format!("\n\nPackages that change:\n{}", others.join("\n")) };
                Proposal::new(format!("Remove {}?", found.name()), &text, "Remove", ("What changes", changer.shown() + &more))
            };

            // Known before the configuration forgets the app.
            let folders = find_leftovers(&found.names.iter().cloned().collect::<Vec<_>>(), &own, &self.home);
            let old = resolve(&profile);
            changer.finish(tree, work, &listing, &propose, HistoryEntry::about(HistoryKind::Remove, found.name(), ""))?;
            registry::register(&repo);
            Ok(ChangeResult::Removed(Removed { name: found.name().into(), folders, paths: find_lost_paths(&old, &resolve(&profile)) }))
        })
    }
}

/// Edit the copy until this app, and only it, is gone. The folders of the home
/// folder that it said are its own.
fn edit(changer: &mut Changer, tree: &Path, work: &Path, found: &Target) -> Result<Vec<String>> {
    // What a list calls an app can be its command rather than its name.
    let is_it = |app: &App| {
        found
            .id
            .as_ref()
            .map_or_else(|| found.names.contains(&app.id), |id| app.id == *id)
    };
    if let Some(app) = registry::apps()
        .into_iter()
        .find(|app| app.added && is_it(app))
    {
        let folder = format!("{}/{}", registry::added_folder(), app.id);
        let info = read_json(&tree.join(&folder).join("app.json"))?;
        for file in list_files(tree, Path::new(&folder)) {
            changer.write(tree, &file, None)?;
        }
        changer.pins = if app.unpinned() {
            Vec::new()
        } else {
            vec![(app.clone(), None)]
        };
        pins::write_pins(tree, &changer.pins)?;
        if find_problem(changer, tree, found)?.is_some() {
            return Err(Error::new(format!(
                "{} could not be removed safely; nothing was changed",
                app.name
            )));
        }
        return Ok(own_folders(&info));
    }
    let files: BTreeSet<&str> = found
        .entries
        .iter()
        .filter_map(|entry| changer::repo_file(&entry.file))
        .collect();
    if !files.is_empty() {
        let mut plain = true;
        for place in files.iter().map(|file| nix_path(file)) {
            let text = std::fs::read_to_string(tree.join(&place))
                .ok()
                .and_then(|text| remove_entry(&text, &found.names));
            let Some(text) = text else {
                plain = false;
                break;
            };
            changer.write(tree, &place, Some(&text))?;
        }
        if plain {
            changer.emit(Event::Proving);
            if find_problem(changer, tree, found)?.is_none() {
                return Ok(Vec::new());
            }
        }
        changer.take_back(tree)?;
    }
    if changer.assistant.is_none() {
        return Err(Error::new(format!(
            "{} is not a simple entry in your configuration, and neither Claude nor Codex is installed to work out the edit",
            found.name()
        )));
    }
    edit_with_ai(changer, tree, work, found, &files)?;
    Ok(Vec::new())
}

/// What an app.json says the app keeps in the home folder.
pub fn own_folders(info: &Value) -> Vec<String> {
    let own = Some(js::text(info, "configDir"))
        .filter(|name| !name.is_empty())
        .map(|name| format!(".config/{name}"));
    own.into_iter().chain(js::texts(info, "dataDirs")).collect()
}

fn edit_with_ai(
    changer: &mut Changer,
    tree: &Path,
    work: &Path,
    found: &Target,
    files: &BTreeSet<&str>,
) -> Result<()> {
    let given = find_relevant_files(tree, &found.names, files);
    let shown: Vec<String> = given
        .iter()
        .map(|(file, text)| format!("===== {file} =====\n{text}"))
        .collect();
    let by = if files.is_empty() {
        "a NixOS module, through an option".into()
    } else {
        files.iter().copied().collect::<Vec<_>>().join(", ")
    };
    let names = found
        .names
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    let task = format!(
        "App to remove: {names}\nInstalled by: {by}\n\n{}",
        shown.join("\n\n")
    );
    let given: Files = given.into_iter().collect();
    let (mut problem, mut wrong) = (String::new(), String::new());
    for attempt in 0..ATTEMPTS {
        changer.emit(Event::Thinking(None));
        let answer = changer.think(
            work,
            SYSTEM,
            &(task.clone() + &problem),
            &schema(),
            attempt > 0,
        )?;
        if !js::flag(&answer, "possible", false) {
            return Err(Error::new(format!(
                "Not removed: {}",
                js::text(&answer, "reason")
            )));
        }
        changer.emit(Event::Proving);
        let edits = answer["edits"].as_array().cloned().unwrap_or_default();
        wrong = match apply_edits(&given, &edits) {
            Err(wrong) => wrong,
            Ok(texts) => {
                for (file, text) in texts {
                    changer.write(tree, &file, Some(&text))?;
                }
                match find_problem(changer, tree, found)? {
                    None => return Ok(()),
                    Some(wrong) => wrong,
                }
            }
        };
        changer.take_back(tree)?;
        changer.tell_problem(&wrong);
        problem = format!(
            "\n\n===== Your previous answer =====\n{}\n\nIt was wrong: {wrong}\nCorrect it.",
            js::to_line(&edits)
        );
    }
    Err(Error::with_details(
        format!(
            "No safe edit was found to remove {}; nothing was changed",
            found.name()
        ),
        wrong,
    ))
}

/// None when exactly this app is gone.
fn find_problem(changer: &Changer, tree: &Path, found: &Target) -> Result<Option<String>> {
    let after = match changer.listing(tree) {
        Err(Error::Cancelled) => return Err(Error::Cancelled),
        Err(stop) => {
            return Ok(Some(format!(
                "the configuration has an error:\n{}",
                last_chars(stop.details(), 3000)
            )));
        }
        Ok(after) => after,
    };
    let left: BTreeSet<&str> = after
        .packages
        .iter()
        .filter(|entry| found.names.contains(plain_name(&entry.name)))
        .map(|entry| entry.file.rsplit("-source/").next().unwrap_or_default())
        .collect();
    if !left.is_empty() {
        return Ok(Some(format!(
            "it is still installed, by {}",
            left.into_iter().collect::<Vec<_>>().join(", ")
        )));
    }
    let (lost, gained) = diff_listings(found.listing, &after);
    let others: Vec<String> = lost
        .iter()
        .filter(|name| !found.names.contains(*name))
        .map(|name| format!("{name} was removed"))
        .chain(gained.iter().map(|name| format!("{name} was added")))
        .collect();
    Ok((!others.is_empty()).then(|| format!("other packages changed: {}", others.join(", "))))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::changes::changer::tests::Case;
    use crate::changes::history;
    use crate::changes::system::undo;

    pub fn remover(case: &Case, name: &str) -> Box<Remover> {
        Box::new(Remover {
            home: case.repo.clone(),
            ..Remover::new(name, "", None)
        })
    }

    #[test]
    fn remove() {
        let case = Case::new();
        let done = case.run(remover(&case, "c"), true, None).unwrap();
        assert!(matches!(done, ChangeResult::Removed(Removed { name, .. }) if name == "c"));
        assert_eq!(case.apps(), "[\n  a\n  b\n  d\n  e\n  f\n]\n");
        assert!(case.is_free());
    }

    #[test]
    fn no_means_no() {
        let case = Case::new();
        assert_eq!(
            case.run(remover(&case, "c"), false, None),
            Err(Error::Cancelled)
        );
        assert!(case.apps().contains("  c\n") && case.is_free());
    }

    #[test]
    fn edits_made_meanwhile_are_kept() {
        let case = Case::new();
        let file = case.repo.join("apps.nix");
        case.run(
            remover(&case, "b"),
            true,
            Some(Box::new(move || {
                std::fs::write(&file, "[\n  a\n  b\n  c\n  d\n  e\n  f\n  g\n]\n").unwrap()
            })),
        )
        .unwrap();
        assert_eq!(case.apps(), "[\n  a\n  c\n  d\n  e\n  f\n  g\n]\n");
    }

    #[test]
    fn a_conflict_is_reported_and_nothing_overwritten() {
        let case = Case::new();
        let (file, mine) = (
            case.repo.join("apps.nix"),
            "[\n  a\n  b # mine\n  c\n  d\n  e\n  f\n]\n",
        );
        let result = case.run(
            remover(&case, "b"),
            true,
            Some(Box::new(move || std::fs::write(&file, mine).unwrap())),
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .starts_with("Installed, but")
        );
        assert_eq!(case.apps(), mine);
    }

    #[test]
    fn an_added_app() {
        let case = Case::new();
        let info = json!({"name": "Tool", "summary": "s", "command": "tool", "icon": "", "repo": "o/tool", "tag": "v{v}", "asset": "tool", "pattern": r"\d+",
            "listTags": false, "configDir": "tool", "dataDirs": []});
        for (name, text) in [
            ("app.json", info.to_string()),
            ("package.nix", "{ }: { }\n".into()),
        ] {
            pins::put(&case.repo, &format!("added-apps/tool/{name}"), Some(&text)).unwrap();
        }
        let listed = || {
            process::git(&case.repo, &["ls-files", "added-apps"])
                .unwrap()
                .out
                .lines()
                .count()
        };
        let pins = || std::fs::read_to_string(case.repo.join(registry::local_pins())).unwrap();
        assert_eq!(listed(), 2);
        case.run(remover(&case, "tool"), true, None).unwrap();
        assert_eq!(
            (
                listed(),
                case.repo.join("added-apps").exists(),
                pins().as_str()
            ),
            (0, false, "{}\n")
        );
        assert!(registry::find("tool").is_none());
        // Undo brings the files, the pin and Git's knowledge of them back.
        let event = history::fetch(&case.state).remove(0);
        assert_eq!(
            (event.kind, undo::find_obstacle(&event, &case.repo)),
            (HistoryKind::Remove, None)
        );
        case.run(undo::build(event), true, None).unwrap();
        assert_eq!(
            (listed(), serde_json::from_str::<Value>(&pins()).unwrap()),
            (2, json!({"tool": {"version": "1.0"}}))
        );
    }
}
