use std::rc::Rc;

use crate::changes::system::undo;
use crate::structures::{ChangeResult, HistoryEntry};
use crate::ui::Window;
use crate::ui::dialogs::{ChangeDialog, ChangeStep, Plan, StepTitles};

const UNDOING: StepTitles = &[
    (ChangeStep::Finding, "Find what it was before"),
    (ChangeStep::Building, "Check the whole system"),
    (ChangeStep::Installing, "Go back"),
];

/// Takes back one event of the history.
pub struct UndoDialog {
    base: Rc<ChangeDialog>,
    event: HistoryEntry,
}

impl UndoDialog {
    pub fn new(window: &Window, event: HistoryEntry) -> Rc<Self> {
        Rc::new(Self {
            base: ChangeDialog::new(window, "Undo", 360),
            event,
        })
    }

    /// Open it and begin.
    pub fn present(self: &Rc<Self>) {
        self.base.present(self);
        let plan = Plan {
            steps: UNDOING,
            assistant: None,
            only_asks: false,
            back: None,
        };
        let base = self.base.clone();
        let change = undo::build(self.event.clone());
        self.base.run_change(plan, change, move |result| {
            let restart = result == ChangeResult::Undone { next_boot: true };
            base.window.toast(if restart {
                "Undone. Restart to finish."
            } else {
                "Undone."
            });
            base.window.reload_page("system");
            base.close();
        });
    }
}
