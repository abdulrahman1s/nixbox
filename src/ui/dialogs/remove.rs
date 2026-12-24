use std::rc::Rc;

use crate::ui::Window;

/// Removes an installed app, then offers to delete what it leaves behind.
pub struct RemoveDialog {}

impl RemoveDialog {
    pub fn new(_window: &Window, _name: &str, _path: &str) -> Rc<Self> {
        todo!()
    }

    pub fn present(self: &Rc<Self>) {
        todo!()
    }
}
