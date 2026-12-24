//! An app in the list of the window.

use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;

use crate::structures::{App, AppStatus};
use crate::ui::{
    ProgressRow, ReleaseNotesDialog, Shown, Window, app_tile, label, set_spoken, text_button,
};
use crate::utils::human_size;

/// Clones are the same row.
#[derive(Clone)]
pub struct AppRow(Rc<Inner>);

struct Inner {
    root: gtk::ListBoxRow,
    status: AppStatus,
    top: gtk::Box,
    buttons: gtk::Box,
    update: gtk::Button,
    progress: ProgressRow,
}

fn versions(status: &AppStatus) -> gtk::Box {
    let line = gtk::Box::builder().spacing(6).build();
    let installed = &status.installed;
    if let Some(latest) = status.latest.as_ref().filter(|_| status.outdated()) {
        line.append(&label(installed, &["dim-label", "numbers"]));
        line.append(&label("→", &["dim-label"]));
        line.append(&label(latest, &["version-new", "numbers"]));
        if let Some(size) = status.size.filter(|size| *size > 0) {
            let size = format!("· {}", human_size(size));
            line.append(&label(&size, &["dim-label", "numbers"]));
        }
    } else if let Some(error) = &status.error {
        let text = label(&format!("{installed} · {error}"), &["warning"]);
        text.set_tooltip_text(Some(error));
        line.append(&text);
    } else {
        let text = format!("{installed} · {}", status.app.summary);
        line.append(&label(&text, &["dim-label"]));
    }
    line
}

impl AppRow {
    pub fn new(window: &Window, status: &AppStatus) -> Self {
        let app = &status.app;
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        text.append(&label(&app.name, &["app-name"]));
        text.append(&versions(status));

        let (to, given) = (window.clone(), app.clone());
        let update = text_button("Update", &[], move || to.start(vec![given.clone()]));
        update.set_visible(status.outdated());
        set_spoken(&update, &format!("Update {}", app.name));
        let (to, given) = (window.clone(), status.clone());
        let notes = text_button("What's new", &["flat"], move || {
            ReleaseNotesDialog::new(&to, &given).present();
        });
        notes.set_visible(status.outdated());
        set_spoken(&notes, &format!("Release notes for {}", app.name));

        let main = gtk::Box::builder().spacing(12).hexpand(true).build();
        let icon = app.icon.as_deref().unwrap_or_default();
        main.append(&app_tile(icon, !app.gui, false));
        main.append(&text);
        let buttons = gtk::Box::builder()
            .spacing(6)
            .valign(gtk::Align::Center)
            .build();
        buttons.append(&notes);
        buttons.append(&update);
        let arrow = gtk::Image::from_icon_name("go-next-symbolic");
        arrow.add_css_class("dim-label");
        buttons.append(&arrow);
        let top = gtk::Box::builder().spacing(12).build();
        top.append(&main);
        top.append(&buttons);

        let (pausing, paused) = (window.clone(), app.clone());
        let (cancelling, cancelled) = (window.clone(), app.clone());
        let progress = ProgressRow::new(
            move || pausing.toggle_pause(Some(&paused)),
            move || cancelling.cancel_app(&cancelled),
        );
        progress.row.set_margin_top(10);

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(14)
            .margin_end(14)
            .build();
        content.append(&top);
        content.append(&progress.root);
        let root = gtk::ListBoxRow::builder()
            .activatable(true)
            .selectable(false)
            .css_classes(["app-row"])
            .child(&content)
            .build();
        Self(Rc::new(Inner {
            root,
            status: status.clone(),
            top,
            buttons,
            update,
            progress,
        }))
    }

    pub fn widget(&self) -> &gtk::ListBoxRow {
        &self.0.root
    }

    pub fn status(&self) -> &AppStatus {
        &self.0.status
    }

    pub fn app(&self) -> &Arc<App> {
        &self.0.status.app
    }

    /// The buttons go below, so that the versions stay readable.
    pub fn set_narrow(&self, narrow: bool) {
        let (orientation, spacing, align) = if narrow {
            (gtk::Orientation::Vertical, 6, gtk::Align::End)
        } else {
            (gtk::Orientation::Horizontal, 12, gtk::Align::Fill)
        };
        self.0.top.set_orientation(orientation);
        self.0.top.set_spacing(spacing);
        self.0.buttons.set_halign(align);
    }

    pub fn set_updatable(&self, updatable: bool) {
        self.0.update.set_sensitive(updatable);
    }

    pub fn show_progress(&self, now: &Shown) {
        self.0.update.set_visible(false);
        self.0.progress.show(now);
    }

    pub fn hide_progress(&self) {
        self.0.progress.hide();
        self.0.update.set_visible(self.0.status.outdated());
    }
}
