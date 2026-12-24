//! What the pages of apps have in common.

use adw::prelude::*;
use gtk::gio;

use crate::ui::{Window, app_tile, paragraph};

pub fn new_list() -> gtk::ListBox {
    gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build()
}

/// A row that says something. The title and the text are shown as they are.
pub fn new_fact(title: &str, text: &str) -> adw::ActionRow {
    // Set together, the texts would be read as markup first.
    let row = adw::ActionRow::builder().use_markup(false).build();
    row.set_title(title);
    row.set_subtitle(text);
    row
}

/// A fact that leads to a web page, if there is one.
pub fn new_link(title: &str, text: &str, address: &str, window: &Window) -> adw::ActionRow {
    let row = new_fact(title, text);
    if address.is_empty() {
        return row;
    }
    row.set_activatable(true);
    row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
    let (window, address) = (window.widget().downgrade(), address.to_owned());
    row.connect_activated(move |_| {
        gtk::UriLauncher::new(&address).launch(
            window.upgrade().as_ref(),
            gio::Cancellable::NONE,
            |result| {
                if let Err(error) = result {
                    log::warn!("The web page did not open: {error}");
                }
            },
        );
    });
    row
}

/// The icon, name and purpose at the top of an app's page.
pub fn new_heading(name: &str, icon: &str, summary: &str, terminal: bool) -> gtk::Box {
    let text = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();
    text.append(&paragraph(name, &["title-2"]));
    text.append(&paragraph(summary, &["dim-label"]));
    let heading = gtk::Box::builder().spacing(16).build();
    heading.append(&app_tile(icon, terminal, true));
    heading.append(&text);
    heading
}

/// How to start an app that was just installed.
pub fn describe_start(command: &str, next_boot: bool) -> String {
    let first = if next_boot {
        "Restart the computer first. "
    } else {
        ""
    };
    if command.is_empty() {
        format!("{first}Open it from the app launcher.")
    } else {
        format!("{first}Type {command} in a terminal to use it.")
    }
}
