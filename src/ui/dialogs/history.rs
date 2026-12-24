use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;

use crate::changes::history;
use crate::changes::system::undo::find_obstacle;
use crate::config::paths;
use crate::structures::HistoryEntry;
use crate::ui::dialogs::{UndoDialog, new_fact, new_list};
use crate::ui::{
    Window, label, page_box, paragraph, run_in_background, scrolled, set_spoken, text_button,
};

const SHOWN: usize = 100;

/// The list of what was updated, added and removed, with Undo.
pub struct HistoryDialog {
    dialog: adw::Dialog,
    view: adw::ToolbarView,
    window: Window,
}

/// The newest events, with the reason when one cannot be undone.
fn find_events(repo: &Path) -> Vec<(HistoryEntry, Option<&'static str>)> {
    let events = history::fetch(&paths::state_path());
    let undone = history::undone(&events);
    let judge = |event: HistoryEntry| {
        let reason = if undone.contains(&event.time.to_bits()) {
            Some("Undone")
        } else {
            find_obstacle(&event, repo)
        };
        (event, reason)
    };
    events.into_iter().take(SHOWN).map(judge).collect()
}

impl HistoryDialog {
    pub fn new(window: &Window) -> Rc<Self> {
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        let dialog = adw::Dialog::builder()
            .title("History")
            .content_width(560)
            .content_height(640)
            .child(&view)
            .build();
        Rc::new(Self {
            dialog,
            view,
            window: window.clone(),
        })
    }

    pub fn present(self: &Rc<Self>) {
        self.dialog.present(Some(self.window.widget()));
        let (this, repo) = (self.clone(), self.window.repo().to_owned());
        run_in_background(
            move || Ok(find_events(&repo)),
            move |events| this.show(events.unwrap_or_default()),
        );
    }

    fn show(&self, events: Vec<(HistoryEntry, Option<&'static str>)>) {
        if events.is_empty() {
            let nothing = adw::StatusPage::builder()
                .icon_name("document-open-recent-symbolic")
                .title("Nothing yet")
                .description("Updates, added and removed apps are listed here from now on.")
                .build();
            self.view.set_content(Some(&nothing));
            return;
        }
        let (page, list) = (page_box(), new_list());
        let hint = paragraph(
            "Undoing one app keeps everything you did after it.",
            &["dim-label"],
        );
        hint.set_margin_start(4);
        page.append(&hint);
        page.append(&list);
        for (event, reason) in events {
            list.append(&self.build_row(event, reason));
        }
        self.view.set_content(Some(&scrolled(&page)));
    }

    fn build_row(&self, event: HistoryEntry, reason: Option<&str>) -> adw::ActionRow {
        let row = new_fact(&event.title(), &event.detail());
        row.set_title_lines(2);
        row.set_subtitle_lines(3);
        if let Some(reason) = reason {
            row.add_suffix(&label(reason, &["dim-label", "caption"]));
            return row;
        }
        let spoken = format!("Undo: {}", event.title());
        // The button is part of the dialog, so it must not hold on to it.
        let (dialog, window) = (self.dialog.downgrade(), self.window.clone());
        let button = text_button("Undo…", &["flat"], move || {
            if let Some(dialog) = dialog.upgrade() {
                dialog.force_close();
            }
            UndoDialog::new(&window, event.clone()).present();
        });
        button.set_sensitive(!self.window.busy());
        set_spoken(&button, &spoken);
        row.add_suffix(&button);
        row
    }
}
