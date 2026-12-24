use std::rc::Rc;

use crate::ui::Window;

/// The list of what was updated, added and removed, with Undo.
pub struct HistoryDialog {}

impl HistoryDialog {
    pub fn new(_window: &Window) -> Rc<Self> {
        todo!()
    }

    pub fn present(self: &Rc<Self>) {
        todo!()
    }
}
