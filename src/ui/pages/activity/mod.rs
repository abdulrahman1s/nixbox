//! What apps used: screen time, resources and permissions, over time.

mod rows;
mod view;

use std::rc::Rc;

use adw::prelude::*;

pub use view::ActivityView;

use crate::ui::pages::Page;

#[derive(Clone)]
pub struct ActivityPage(Rc<ActivityView>);

impl ActivityPage {
    pub fn new() -> Self {
        Self(ActivityView::new(None))
    }
}

impl Page for ActivityPage {
    fn widget(&self) -> gtk::Widget {
        self.0.root.clone().upcast()
    }

    fn refresh(&self) {
        self.0.refresh();
    }
}
