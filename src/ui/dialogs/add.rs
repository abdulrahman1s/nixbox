use std::rc::Rc;

use crate::ui::Window;

/// Adds an app from its GitHub page.
pub struct AddDialog {}

impl AddDialog {
    pub fn new(_window: &Window, _link: &str) -> Rc<Self> {
        todo!()
    }

    pub fn present(self: &Rc<Self>) {
        todo!()
    }
}
