//! The page with the installed apps.

use std::cell::{OnceCell, RefCell};

use adw::prelude::*;
use gtk::glib;

use super::Window;
use crate::changes::apps::check;
use crate::structures::{App, AppStatus};
use crate::ui::dialogs::AppDialog;
use crate::ui::pages::Page;
use crate::ui::{AppRow, clear, hero, label, page_box, scrolled, text_button};
use crate::utils::{format_time, human_size, now, plural};

pub(super) struct AppList {
    stack: gtk::Stack,
    failure: adw::StatusPage,
    page: gtk::Box,
    head: adw::Bin,
    rows: RefCell<Vec<AppRow>>,
    update_all: RefCell<Option<gtk::Button>>,
    refresh_button: OnceCell<gtk::Button>,
    add_button: OnceCell<gtk::Button>,
}

/// The list as one of the tabs.
pub(super) struct AppsPage(pub(super) Window);

impl Page for AppsPage {
    fn widget(&self) -> gtk::Widget {
        self.0.0.list.stack.clone().upcast()
    }

    fn refresh(&self) {
        self.0.check();
    }

    fn open(&self) {}

    fn set_narrow(&self, narrow: bool) {
        for row in self.0.0.list.rows() {
            row.set_narrow(narrow);
        }
    }

    fn set_busy(&self, busy: bool) {
        let list = &self.0.0.list;
        // More apps can join an app update.
        let free = !busy || self.0.updating_apps();
        if let Some(button) = list.update_all.borrow().as_ref() {
            button.set_sensitive(free);
        }
        for row in list.rows() {
            row.set_updatable(free);
        }
        if let Some(button) = list.refresh_button.get() {
            button.set_sensitive(!busy && !self.0.0.checking.get());
        }
        if let Some(button) = list.add_button.get() {
            button.set_sensitive(!busy);
        }
    }
}

/// `Checked at 18:18` or `Checked on 24 December, 18:18`.
fn describe_check(checked: f64, now: f64) -> String {
    let day = |time| format_time(time, "%F");
    if day(checked) == day(now) {
        format_time(checked, "Checked at %H:%M")
    } else {
        format_time(checked, "Checked on %d %B, %H:%M")
    }
}

impl AppList {
    pub(super) fn new() -> Self {
        Self {
            stack: gtk::Stack::builder()
                .transition_type(gtk::StackTransitionType::Crossfade)
                .build(),
            failure: adw::StatusPage::builder()
                .icon_name("network-offline-symbolic")
                .title("Could not check for updates")
                .build(),
            page: page_box(),
            head: adw::Bin::new(),
            rows: RefCell::default(),
            update_all: RefCell::default(),
            refresh_button: OnceCell::new(),
            add_button: OnceCell::new(),
        }
    }

    pub(super) fn set_refresh_button(&self, button: gtk::Button) {
        let _ = self.refresh_button.set(button);
    }

    pub(super) fn set_add_button(&self, button: gtk::Button) {
        let _ = self.add_button.set(button);
    }

    pub(super) fn rows(&self) -> Vec<AppRow> {
        self.rows.borrow().clone()
    }

    pub(super) fn row(&self, app: &App) -> Option<AppRow> {
        let rows = self.rows.borrow();
        rows.iter().find(|row| row.app().as_ref() == app).cloned()
    }

    pub(super) fn show_loading(&self) {
        self.stack.set_visible_child_name("loading");
    }

    pub(super) fn show_failure(&self, message: &str) {
        let text = glib::markup_escape_text(message);
        self.failure.set_description(Some(&text));
        self.stack.set_visible_child_name("failure");
    }
}

impl Window {
    pub(super) fn fill_list(&self) {
        let list = &self.0.list;
        let loading = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(16)
            .valign(gtk::Align::Center)
            .build();
        let spinner = adw::Spinner::builder()
            .width_request(36)
            .height_request(36)
            .halign(gtk::Align::Center)
            .build();
        loading.append(&spinner);
        let text = gtk::Label::new(Some("Checking for updates…"));
        text.add_css_class("dim-label");
        loading.append(&text);
        list.stack.add_named(&loading, Some("loading"));

        let to = self.clone();
        let retry = text_button("Try Again", &["pill", "suggested-action"], move || {
            to.check()
        });
        retry.set_halign(gtk::Align::Center);
        list.failure.set_child(Some(&retry));
        list.stack.add_named(&list.failure, Some("failure"));
        list.stack.add_named(&scrolled(&list.page), Some("list"));
    }

    pub(super) fn show_list(&self) {
        let list = &self.0.list;
        let statuses = self.statuses();
        clear(&list.page);
        list.page.append(&list.head);
        let (outdated, current): (Vec<_>, Vec<_>) =
            statuses.into_iter().partition(AppStatus::outdated);
        let updates = outdated.len();
        // Updates are what the page is for; they stay together at the top.
        let available = (updates > 0).then_some(("Available", outdated));
        let mut rows = Vec::new();
        for (title, group) in available
            .into_iter()
            .chain(check::group_by_category(&current))
        {
            let section = gtk::Box::new(gtk::Orientation::Vertical, 8);
            let heading = label(title, &["heading"]);
            heading.set_margin_start(4);
            section.append(&heading);
            section.append(&self.listing(&group, &mut rows));
            list.page.append(&section);
        }
        list.rows.replace(rows);
        self.0.tabs.set_badge("apps", updates);
        list.stack.set_visible_child_name("list");
        self.show_head();
    }

    fn listing(&self, group: &[AppStatus], rows: &mut Vec<AppRow>) -> gtk::ListBox {
        let listing = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        for status in group {
            let row = AppRow::new(self, status);
            row.set_narrow(self.0.narrow.get());
            listing.append(row.widget());
            rows.push(row);
        }
        let (to, group) = (self.clone(), group.to_vec());
        listing.connect_row_activated(move |_, row| {
            let chosen = usize::try_from(row.index()).ok();
            if let Some(status) = chosen.and_then(|place| group.get(place)) {
                AppDialog::new(&to, status.clone()).present();
            }
        });
        listing
    }

    pub(super) fn show_head(&self) {
        let mut outdated = self.statuses();
        outdated.retain(AppStatus::outdated);
        let count = outdated.len();
        let title = if count > 0 {
            format!("{count} update{} available", plural(count))
        } else {
            "Everything is up to date".into()
        };
        let checked = if self.0.checking.get() {
            "Checking…".into()
        } else {
            describe_check(self.0.checked.get(), now())
        };
        let size: u64 = outdated.iter().filter_map(|status| status.size).sum();
        let subtitle = if size > 0 {
            format!("{} to download · {checked}", human_size(size))
        } else {
            checked
        };
        let to = self.clone();
        let apps: Vec<_> = outdated.into_iter().map(|status| status.app).collect();
        let button = text_button("Update All", &["pill", "suggested-action"], move || {
            to.start(apps.clone());
        });
        button.set_visible(count > 1);
        let list = &self.0.list;
        list.head
            .set_child(Some(&hero(&title, &subtitle, &[&button])));
        list.update_all.replace(Some(button));
        self.sync_busy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_it_was_checked() {
        let time = glib::DateTime::from_local(2026, 12, 24, 18, 5, 0.0).unwrap();
        let checked = time.to_unix() as f64;
        assert_eq!(describe_check(checked, checked + 60.0), "Checked at 18:05");
        assert_eq!(
            describe_check(checked, checked + 86400.0),
            "Checked on 24 December, 18:05"
        );
    }
}
