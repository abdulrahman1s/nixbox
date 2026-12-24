use std::rc::Rc;

use adw::prelude::*;

use crate::changes::apps::remove::Remover;
use crate::structures::{ChangeResult, Removed};
use crate::ui::dialogs::{
    ChangeDialog, ChangeStep, LeftFolders, LeftSpace, Plan, StepTitles, load_choice,
};
use crate::ui::{Window, paragraph};

const REMOVING: StepTitles = &[
    (ChangeStep::Finding, "Find it in your configuration"),
    (
        ChangeStep::Proving,
        "Edit a copy and check nothing else changes",
    ),
    (ChangeStep::Building, "Check the whole system"),
    (ChangeStep::Installing, "Remove it"),
];

/// Less than this is not worth asking about.
const WORTHWHILE: u64 = 1_000_000;

/// Removes an installed app, then offers to delete what it leaves behind.
pub struct RemoveDialog {
    base: Rc<ChangeDialog>,
    name: String,
    /// The store path, "" when only the name is known.
    path: String,
}

impl RemoveDialog {
    pub fn new(window: &Window, name: &str, path: &str) -> Rc<Self> {
        Rc::new(Self {
            base: ChangeDialog::new(window, &format!("Remove {name}"), 420),
            name: name.into(),
            path: path.into(),
        })
    }

    /// Open it and begin.
    pub fn present(self: &Rc<Self>) {
        self.base.present(self);
        let assistant = load_choice();
        let plan = Plan {
            steps: REMOVING,
            assistant: assistant.as_ref().map(|chosen| chosen.assistant),
            only_asks: false,
            back: None,
        };
        let remover = Remover::new(&self.name, &self.path, assistant);
        let this = self.clone();
        self.base
            .run_change(plan, Box::new(remover), move |result| {
                if let ChangeResult::Removed(removed) = result {
                    this.show_leftovers(removed);
                }
            });
    }

    /// What is left to do: its settings, and its space.
    fn show_leftovers(self: &Rc<Self>, removed: Removed) {
        let title = paragraph(&format!("{} is removed", removed.name), &["title-2"]);
        title.set_margin_top(6);
        self.base.set_body(&[title.upcast()]);
        self.base.show_done();
        if !removed.folders.is_empty() {
            self.base.dialog.set_content_height(600);
            let folders = LeftFolders::new(&self.base.window, removed.folders);
            self.base.body.append(&folders.root);
        }
        if removed.paths.values().sum::<u64>() >= WORTHWHILE {
            let space = LeftSpace::new(&self.base, removed.paths);
            self.base.body.append(&space.root);
        }
    }
}
