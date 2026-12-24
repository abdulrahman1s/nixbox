use std::rc::Rc;

use crate::structures::App;
use crate::ui::Window;
use std::sync::Arc;

/// Repairs an app that was added from GitHub.
pub struct FixDialog {}

impl FixDialog {
    pub fn new(_window: &Window, _app: Arc<App>) -> Rc<Self> {
        todo!()
    }

    pub fn present(self: &Rc<Self>) {
        todo!()
    }
}
