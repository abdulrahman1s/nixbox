use std::rc::Rc;

use crate::structures::AppStatus;
use crate::ui::Window;

/// The page of one app: its version, what it may use, and what to do with it.
pub struct AppDialog {}

impl AppDialog {
    pub fn new(_window: &Window, _status: AppStatus) -> Rc<Self> {
        todo!()
    }

    pub fn present(self: &Rc<Self>) {
        todo!()
    }
}
