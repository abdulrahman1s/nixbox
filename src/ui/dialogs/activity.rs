use adw::prelude::*;

use crate::recorder::names::display_name;
use crate::ui::pages::activity::ActivityView;

/// The history of one app, over the window that `parent` is in.
pub fn show_app(parent: &impl IsA<gtk::Widget>, app: &str) {
    let content = ActivityView::new(Some(app.into()));
    content.refresh();
    let view = adw::ToolbarView::builder().content(&content.root).build();
    view.add_top_bar(&adw::HeaderBar::new());
    let dialog = adw::Dialog::builder()
        .title(display_name(app))
        .content_width(580)
        .content_height(700)
        .child(&view)
        .build();
    // The dialog keeps its content.
    dialog.connect_closed(move |_| content.root.set_visible(false));
    dialog.present(Some(parent));
}
