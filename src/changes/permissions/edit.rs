//! Change what the sandbox of an app allows; its package stays as it is.

use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use crate::changes::apps::writer::{PackageWriter, SANDBOX_PARTS};
use crate::changes::changer::{Change, Changer, PendingListing};
use crate::changes::updater::Updater;
use crate::config::registry;
use crate::structures::{
    ChangeResult, Confirm, Event, Grants, HistoryEntry, HistoryKind, Proposal,
    describe_permissions, diff_listings,
};
use crate::utils::{Error, Result, last_chars, read_json};

pub struct PermissionEditor {
    pub id: String,
    pub grants: Grants,
}

/// A writer for an app that is already there.
pub fn open_app<'a>(
    changer: &'a mut Changer,
    tree: &'a Path,
    work: &'a Path,
    id: &str,
) -> Result<PackageWriter<'a>> {
    let file = tree
        .join(registry::added_folder())
        .join(id)
        .join("app.json");
    let Value::Object(info) = read_json(&file)? else {
        return Err(Error::new(format!("{id} has no usable app.json")));
    };
    Ok(PackageWriter::new(changer, tree, work, id.into(), info))
}

fn check(name: &str, sandboxed: bool, old: &Grants, new: &Grants) -> Result<()> {
    let unknown = new.unknown_to(old);
    if !unknown.is_empty() {
        return Err(Error::new(format!(
            "There is no permission called {}",
            unknown.join(", ")
        )));
    }
    if !sandboxed {
        return Err(Error::new(format!(
            "{name} runs without a sandbox, so there is nothing to allow or forbid"
        )));
    }
    if !new.has_window() {
        return Err(Error::new(format!(
            "{name} needs to open windows, on Wayland or the old way (x11)"
        )));
    }
    if new == old {
        return Err(Error::new("These are its permissions already"));
    }
    Ok(())
}

impl Change for PermissionEditor {
    fn run(self: Box<Self>, updater: Arc<Updater>, confirm: Confirm) -> Result<ChangeResult> {
        let mut changer = Changer::new(updater, None, confirm);
        changer.run(|changer, tree, work, before| {
            changer.emit(Event::Finding);
            let mut writer = open_app(changer, tree, work, &self.id)?;
            let old = writer.grants();
            check(writer.name(), writer.is_sandboxed(), &old, &self.grants)?;
            self.grants.write_to(&mut writer.info);
            writer.write_info()?;
            writer.changer.emit(Event::Trying(None));
            let (worked, log) = writer.build(&SANDBOX_PARTS)?;
            if !worked {
                return Err(Error::with_details(
                    "The sandbox cannot be built with these permissions",
                    last_chars(&log, 6000),
                ));
            }
            writer.start_once(&SANDBOX_PARTS);
            conclude(writer, before, &old, String::new())
        })
    }
}

fn describe_change(old: &Grants, new: &Grants, note: String, trial: Option<String>) -> Vec<String> {
    let only_in = |grants: &Grants, other: &Grants| {
        let mut names: Vec<String> = grants
            .names()
            .filter(|name| !other.names().any(|known| known == *name))
            .cloned()
            .collect();
        names.sort();
        names
    };
    let mut text = Vec::new();
    if !note.is_empty() {
        text.push(note);
    }
    for (names, begin) in [
        (only_in(new, old), "It may now also use"),
        (only_in(old, new), "It may no longer use"),
    ] {
        if !names.is_empty() {
            let names = describe_permissions(names.iter().map(String::as_str));
            text.push(format!("{begin}: {names}."));
        }
    }
    text.extend(trial);
    if text.is_empty() {
        text.push("Its package changes; what it may use stays the same.".into());
    }
    text
}

/// Prove that only this app changes, ask, and install.
pub fn conclude(
    writer: PackageWriter,
    before: PendingListing,
    old: &Grants,
    note: String,
) -> Result<ChangeResult> {
    let (name, new, trial) = (
        writer.name().to_owned(),
        writer.grants(),
        writer.trial_text(),
    );
    let (changer, tree, work) = (writer.changer, writer.tree, writer.work);
    changer.emit(Event::Proving);
    let listing = before.listing()?;
    let (lost, gained) = diff_listings(&listing, &changer.listing(tree)?);
    if !lost.is_empty() || !gained.is_empty() {
        return Err(Error::with_details(
            "This would change other apps as well, so it was stopped",
            format!("removed: {}\nadded: {}", lost.join(", "), gained.join(", ")),
        ));
    }
    if changer.shown().is_empty() {
        return Err(Error::new(
            "Nothing had to be changed. The app started in the trial, so describe more exactly what goes wrong",
        ));
    }
    let text = describe_change(old, &new, note, trial);
    let propose = |changer: &Changer, _: &Path| {
        let details = ("What changes", changer.shown());
        Proposal::new(format!("Change {name}?"), &text, "Change", details)
    };
    let event = HistoryEntry::about(HistoryKind::Change, &name, "");
    let next_boot = changer.finish(tree, work, &listing, &propose, event)?;
    registry::register(&changer.updater.repo);
    Ok(ChangeResult::Changed { name, next_boot })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grants(presets: &[&str], folders: &[&str]) -> Grants {
        let owned = |names: &[&str]| names.iter().map(|&name| name.to_owned()).collect();
        Grants {
            presets: owned(presets),
            folders: owned(folders),
        }
    }

    #[test]
    fn what_cannot_be_done() {
        let old = grants(&["wayland", "odd"], &[]);
        let told = |sandboxed, new: &Grants| {
            let result = check("Tool", sandboxed, &old, new);
            result
                .err()
                .map_or(String::new(), |error| error.to_string())
        };
        assert_eq!(told(true, &grants(&["x11", "odd"], &["Music"])), "");
        for (sandboxed, new, message) in [
            (
                true,
                grants(&["wayland", "nonsense"], &[]),
                "no permission called nonsense",
            ),
            (false, grants(&["wayland"], &[]), "without a sandbox"),
            (true, grants(&["gpu"], &[]), "needs to open windows"),
            (true, old.clone(), "already"),
        ] {
            assert!(told(sandboxed, &new).contains(message), "{message}");
        }
    }

    #[test]
    fn the_user_is_told_what_changes() {
        let (old, new) = (
            grants(&["wayland", "usb"], &[]),
            grants(&["wayland"], &["Music"]),
        );
        assert_eq!(
            describe_change(&old, &new, String::new(), Some("It opened.".into())),
            [
                "It may now also use: your Music folder.",
                "It may no longer use: USB devices.",
                "It opened."
            ]
        );
        assert_eq!(describe_change(&old, &old, String::new(), None).len(), 1);
    }
}
