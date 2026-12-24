//! The apps of a running update: what each is doing, and what to ask.

use std::sync::Arc;

use crate::structures::{App, Proposal, UpdatePlan};
use crate::ui::Shown;

#[derive(Default)]
pub(super) struct Batch {
    /// An update of apps runs.
    pub(super) running: bool,
    pub(super) active: Vec<(Arc<App>, AppStage)>,
    /// Chosen too late to join it.
    pub(super) queue: Vec<Arc<App>>,
    /// What happens to all of them.
    pub(super) phase: Option<Phase>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AppStage {
    Waiting,
    Checking,
    Downloading,
    Downloaded,
    Cancelling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Preparing,
    Building,
    Installing,
}

/// What a row says, except while it downloads.
pub(super) fn describe(stage: AppStage, phase: Option<Phase>) -> Option<Shown<'static>> {
    let mut shown = match (stage, phase) {
        (AppStage::Downloading, _) => return None,
        (AppStage::Cancelling, _) => Shown::new("Cancelling…", None),
        (_, Some(Phase::Preparing)) => Shown::new("Checking your configuration…", None),
        (_, Some(Phase::Building)) => Shown::new("Building…", None),
        (_, Some(Phase::Installing)) => {
            Shown::new("Installing… enter your password if asked", None)
        }
        (AppStage::Waiting, None) => Shown::new("Waiting…", Some(0.0)),
        (AppStage::Checking, None) => Shown::new("Finding the newest release…", None),
        (AppStage::Downloaded, None) => Shown::new("Downloaded, waiting for the others", Some(1.0)),
    };
    shown.stoppable = stage != AppStage::Cancelling && phase != Some(Phase::Installing);
    Some(shown)
}

/// What to ask before installing, if anything.
pub(super) fn install_question(plan: &UpdatePlan, away: bool) -> Option<Proposal> {
    // The click and the password are enough when nothing else changes. A
    // password prompt out of nowhere is not, so a hidden window asks.
    let plain = plan.other_changes.is_empty()
        && plan.failed.is_empty()
        && !plan.pending_edits
        && !plan.next_boot;
    if plain && !away {
        return None;
    }
    let mut parts = Vec::new();
    if !plan.failed.is_empty() {
        let names: Vec<&str> = plan.failed.iter().map(|app| app.name.as_str()).collect();
        parts.push(format!(
            "{} did not build with the new version and stays as it is.",
            names.join(", ")
        ));
    }
    if plan.pending_edits {
        parts.push(
            "Your configuration has edits that are not active yet. They are installed too.".into(),
        );
    }
    if plan.next_boot {
        parts.push("This takes effect after a restart.".into());
    }
    if parts.is_empty() {
        parts.push("It is downloaded and built.".into());
    }
    Some(Proposal::new(
        format!("Install {}?", updated_names(plan)),
        &parts,
        "Install",
        ("Other changes", plan.other_changes.join("\n")),
    ))
}

pub(super) fn updated_names(plan: &UpdatePlan) -> String {
    let names: Vec<&str> = plan
        .updates
        .iter()
        .map(|(app, _, _)| app.name.as_str())
        .collect();
    names.join(", ")
}

impl Batch {
    pub(super) fn stage_mut(&mut self, app: &App) -> Option<&mut AppStage> {
        let found = self.active.iter_mut().find(|(other, _)| **other == *app);
        found.map(|(_, stage)| stage)
    }

    pub(super) fn holds(&self, app: &App) -> bool {
        let mut apps = self
            .active
            .iter()
            .map(|(app, _)| app)
            .chain(self.queue.iter());
        apps.any(|other| **other == *app)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::structures::app::tests::tool;

    fn plan() -> UpdatePlan {
        let app = Arc::new(tool(json!({"name": "Tool"})));
        UpdatePlan {
            updates: vec![(app, "1.0".into(), "1.1".into())],
            ..Default::default()
        }
    }

    #[test]
    fn asks_only_when_there_is_more_to_say() {
        assert_eq!(install_question(&plan(), false), None);
        let hidden = install_question(&plan(), true).unwrap();
        assert_eq!(hidden.heading, "Install Tool?");
        assert_eq!(hidden.text, "It is downloaded and built.");

        let mut more = plan();
        more.next_boot = true;
        more.pending_edits = true;
        more.other_changes = vec!["curl: added".into()];
        let question = install_question(&more, false).unwrap();
        assert!(
            question
                .text
                .ends_with("\n\nThis takes effect after a restart.")
        );
        assert_eq!(question.details.1, "curl: added");
    }

    #[test]
    fn an_installation_cannot_be_stopped() {
        let shown =
            |stage, phase| describe(stage, phase).map(|shown| (shown.text, shown.stoppable));
        assert_eq!(shown(AppStage::Downloading, None), None);
        assert_eq!(shown(AppStage::Waiting, None), Some(("Waiting…", true)));
        assert_eq!(
            shown(AppStage::Downloaded, Some(Phase::Installing)),
            Some(("Installing… enter your password if asked", false))
        );
        assert_eq!(
            shown(AppStage::Cancelling, Some(Phase::Building)),
            Some(("Cancelling…", false))
        );
    }
}
