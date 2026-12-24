use std::rc::Rc;

use crate::structures::HistoryEntry;
use crate::ui::Window;

/// Takes back one event of the history.
pub struct UndoDialog {}

impl UndoDialog {
    pub fn new(_window: &Window, _event: HistoryEntry) -> Rc<Self> {
        todo!()
    }

    pub fn present(self: &Rc<Self>) {
        todo!()
    }
}
