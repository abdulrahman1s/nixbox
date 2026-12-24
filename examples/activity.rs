//! The Activity page alone, with the history in $1: `cargo run --example activity <folder> [app]`.

use adw::prelude::*;
use nixbox::ui::pages::activity::{ActivityPage, show_app};

fn main() {
    let given: Vec<String> = std::env::args().collect();
    let application = adw::Application::builder()
        .application_id("org.example.NixboxActivity")
        .build();
    application.connect_activate(move |application| {
        let page = ActivityPage::new(given[1].clone().into(), None);
        page.refresh();
        let view = adw::ToolbarView::builder().content(&page.root).build();
        view.add_top_bar(&adw::HeaderBar::new());
        let window = adw::ApplicationWindow::builder()
            .application(application)
            .content(&view)
            .default_width(900)
            .default_height(1000)
            .build();
        window.present();
        if let Some(app) = given.get(2) {
            show_app(&window, given[1].as_ref(), app);
        }
        window.connect_destroy(move |_| drop(page.clone()));
    });
    application.run_with_args::<&str>(&[]);
}
