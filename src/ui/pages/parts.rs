//! Pieces that several pages are made of.

use adw::prelude::*;

use crate::ui::{Window, label, text_button};

pub fn boxed_list() -> gtk::ListBox {
    gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build()
}

pub fn listing(rows: impl IntoIterator<Item = impl IsA<gtk::Widget>>) -> gtk::ListBox {
    let list = boxed_list();
    for row in rows {
        list.append(&row);
    }
    list
}

/// A list below its title, with a button beside that.
pub fn section(title: &str, list: &gtk::ListBox, button: Option<&gtk::Button>) -> gtk::Box {
    let name = label(title, &["heading"]);
    name.set_hexpand(true);
    let head = gtk::Box::builder().margin_start(4).build();
    head.append(&name);
    if let Some(button) = button {
        head.append(button);
    }
    let section = column(8);
    section.append(&head);
    section.append(list);
    section
}

pub fn column(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

/// Texts below each other, in the middle of a row.
pub fn text_column() -> gtk::Box {
    let text = column(2);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    text
}

/// A row that says something, as plain text.
pub fn text_row(title: &str, text: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(text)
        .build()
}

pub fn dim_image(icon: &str) -> gtk::Image {
    gtk::Image::builder()
        .icon_name(icon)
        .css_classes(["dim-label"])
        .build()
}

/// Opens a web page.
pub fn web_button(window: &Window, address: &str, text: &str) -> gtk::Button {
    let (window, address) = (window.clone(), address.to_owned());
    text_button(text, &["flat"], move || {
        gtk::UriLauncher::new(&address).launch(
            Some(window.widget()),
            gtk::gio::Cancellable::NONE,
            |result| {
                if let Err(error) = result {
                    log::warn!("a web page could not be opened: {error}");
                }
            },
        );
    })
}
