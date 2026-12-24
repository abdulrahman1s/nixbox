//! Release notes of every version an update brings.

use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib, pango};

use crate::changes::apps::notes;
use crate::structures::{AppStatus, Block, BlockKind, Notes};
use crate::ui::{Window, label, run_in_background, text_button};
use crate::utils::{Result, parse_markdown, regex};

/// Per release.
const MOST_BLOCKS: usize = 200;

/// Clones are the same dialog.
#[derive(Clone)]
pub struct ReleaseNotesDialog {
    window: Window,
    root: adw::Dialog,
    name: String,
    stack: gtk::Stack,
    message: adw::StatusPage,
    body: gtk::Box,
    port: gtk::Viewport,
}

/// The markup, or its plain text where Pango cannot read it.
fn set_markup(text: &gtk::Label, markup: &str) {
    // Links are the label's own; Pango does not know them.
    let known = regex!(r"</?a\b[^>]*>").replace_all(markup, "");
    if pango::parse_markup(&known, '\0').is_ok() {
        text.set_markup(markup);
    } else {
        let plain = regex!(r"<[^>]+>").replace_all(markup, "");
        text.set_text(&plain);
    }
}

fn show_block(block: &Block) -> gtk::Widget {
    let text = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .hexpand(true)
        .build();
    set_markup(&text, &block.markup);
    match block.kind {
        BlockKind::Heading => {
            text.add_css_class("heading");
            text.set_margin_top(8);
        }
        BlockKind::Code => text.add_css_class("release-code"),
        BlockKind::Text => (),
        BlockKind::Item => {
            let row = gtk::Box::builder()
                .spacing(8)
                .margin_start(4 + 16 * block.level as i32)
                .build();
            let dot = gtk::Label::builder()
                .label("•")
                .valign(gtk::Align::Start)
                .css_classes(["dim-label"])
                .build();
            row.append(&dot);
            row.append(&text);
            return row.upcast();
        }
    }
    text.upcast()
}

impl ReleaseNotesDialog {
    pub fn new(window: &Window, status: &AppStatus) -> Self {
        let app = &status.app;
        let outdated = status.outdated();
        let latest = status.latest.as_ref().unwrap_or(&status.installed).clone();
        let stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        let spinner = adw::Spinner::builder()
            .width_request(32)
            .height_request(32)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        stack.add_named(&spinner, Some("loading"));
        let message = adw::StatusPage::new();
        stack.add_named(&message, Some("message"));
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_top(12)
            .margin_bottom(24)
            .margin_start(20)
            .margin_end(20)
            .build();
        // The first link takes the focus; that must not scroll the page to it.
        let port = gtk::Viewport::builder()
            .child(&body)
            .scroll_to_focus(false)
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .child(&port)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        stack.add_named(&scrolled, Some("notes"));

        let root = adw::Dialog::builder()
            .content_width(620)
            .content_height(720)
            .title(&app.name)
            .build();
        let span = if outdated {
            format!("{} → {latest}", status.installed)
        } else {
            status.installed.clone()
        };
        let header = adw::HeaderBar::builder()
            .title_widget(&adw::WindowTitle::new(&app.name, &span))
            .build();
        let (to, address) = (window.clone(), app.notes_url(&latest));
        header.pack_start(&text_button("Open in Browser", &["flat"], move || {
            gtk::UriLauncher::new(&address).launch(
                Some(to.widget()),
                gio::Cancellable::NONE,
                |_| {},
            );
        }));
        let view = adw::ToolbarView::builder().content(&stack).build();
        view.add_top_bar(&header);
        if outdated {
            let (to, open, given) = (window.clone(), root.clone(), app.clone());
            let classes = ["pill", "suggested-action"];
            let update = text_button(&format!("Update to {latest}"), &classes, move || {
                open.close();
                to.start(vec![given.clone()]);
            });
            update.set_halign(gtk::Align::Center);
            update.set_margin_top(10);
            update.set_margin_bottom(10);
            update.set_sensitive(!window.busy() || window.updating_apps());
            view.add_bottom_bar(&update);
        }
        root.set_child(Some(&view));
        let made = Self {
            window: window.clone(),
            root,
            name: app.name.clone(),
            stack,
            message,
            body,
            port,
        };
        let (app, installed) = (app.clone(), status.installed.clone());
        let (state, to) = (window.state().to_owned(), made.clone());
        run_in_background(
            move || notes::fetch(&app, &installed, &latest, &state),
            move |result| to.show(result),
        );
        made
    }

    pub fn present(&self) {
        self.root.present(Some(self.window.widget()));
    }

    fn say(&self, title: &str, text: &str) {
        self.message.set_title(title);
        let text = glib::markup_escape_text(text);
        self.message.set_description(Some(&text));
        self.stack.set_visible_child_name("message");
    }

    fn show(&self, result: Result<(Vec<Notes>, usize)>) {
        let (found, older) = match result {
            Err(error) => {
                self.say("Could not load the release notes", &error.to_string());
                return;
            }
            Ok((found, _)) if found.is_empty() => {
                let text = format!("{} publishes none for this version.", self.name);
                self.say("No release notes", &text);
                return;
            }
            Ok(found) => found,
        };
        for notes in &found {
            self.show_release(notes);
        }
        if older > 0 {
            let text = format!("{older} older releases are not shown.");
            let more = label(&text, &["dim-label"]);
            more.set_margin_top(14);
            self.body.append(&more);
        }
        self.stack.set_visible_child_name("notes");
        let port = self.port.clone();
        glib::timeout_add_local_once(Duration::from_millis(500), move || {
            port.set_scroll_to_focus(true);
        });
    }

    fn show_release(&self, notes: &Notes) {
        let title = gtk::Box::builder().spacing(10).margin_top(14).build();
        title.append(&label(&notes.version, &["release-version", "numbers"]));
        let date = label(&notes.date, &["dim-label", "numbers"]);
        date.set_valign(gtk::Align::Baseline);
        title.append(&date);
        self.body.append(&title);
        let blocks = parse_markdown(&notes.text);
        for block in blocks.iter().take(MOST_BLOCKS) {
            self.body.append(&show_block(block));
        }
        if blocks.len() > MOST_BLOCKS {
            let rest = label("The rest is on the web page.", &["dim-label"]);
            self.body.append(&rest);
        }
    }
}
