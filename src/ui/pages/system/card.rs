use gtk::prelude::*;

use crate::structures::PackageTask;
use crate::ui::pages::parts::column;
use crate::ui::pages::system::board::{Board, legend};
use crate::ui::pages::system::steps::{Stage, StageRow, TaskList};
use crate::ui::{ProgressRow, Shown, Window, label};
use crate::utils::{join_some, thousands};

/// A caption and its value.
pub type Figure = (&'static str, String);

/// The running update: its stages, a large percentage, a bar and the board.
pub struct UpdateCard {
    pub root: gtk::Box,
    pub board: Board,
    pub tasks: TaskList,
    stages: StageRow,
    percent: gtk::Label,
    count: gtk::Label,
    progress: ProgressRow,
    figures: gtk::Box,
    /// The labels of each figure.
    values: Vec<(gtk::Label, gtk::Label)>,
    /// What is only there once the packages are known.
    details: gtk::Box,
    working: gtk::Label,
}

impl UpdateCard {
    pub fn new(window: &Window) -> Self {
        let (stages, board, tasks) = (StageRow::new(), Board::new(), TaskList::new());
        let percent = label("", &["update-percent", "numbers"]);
        let count = label("", &["dim-label", "numbers"]);
        count.set_xalign(1.0);
        count.set_hexpand(true);
        count.set_valign(gtk::Align::End);
        let numbers = gtk::Box::builder().spacing(12).build();
        numbers.append(&percent);
        numbers.append(&count);

        let figures = gtk::Box::builder()
            .spacing(12)
            .homogeneous(true)
            .visible(false)
            .build();
        let values = (0..4).map(|_| {
            let caption = label("", &["caption", "dim-label"]);
            let value = label("", &["title-4", "numbers"]);
            let cell = column(2);
            cell.append(&value);
            cell.append(&caption);
            figures.append(&cell);
            (caption, value)
        });
        let values = values.collect();

        let (pausing, cancelling) = (window.clone(), window.clone());
        let progress = ProgressRow::new(
            move || pausing.toggle_pause(None),
            move || cancelling.cancel(),
        );
        progress.bar.add_css_class("update-bar");

        let working = label("", &["caption", "dim-label"]);
        let details = column(12);
        details.set_visible(false);
        details.append(&board);
        details.append(&working);
        details.append(&legend());

        let root = column(16);
        root.set_css_classes(&["card", "update-card"]);
        root.set_visible(false);
        root.append(&stages.root);
        root.append(&numbers);
        root.append(&progress.root);
        root.append(&tasks.root);
        root.append(&figures);
        root.append(&details);
        Self {
            root,
            board,
            tasks,
            stages,
            percent,
            count,
            progress,
            figures,
            values,
            details,
            working,
        }
    }

    pub fn start(&self) {
        self.set_items(Vec::new());
        self.percent.set_label("");
        self.tasks.start();
        self.root.set_visible(true);
    }

    pub fn set_items(&self, items: Vec<PackageTask>) {
        self.details.set_visible(!items.is_empty());
        self.board.show(items);
        self.follow();
    }

    pub fn show(&self, stage: Stage, now: &Shown, figures: &[Figure]) {
        self.figures.set_visible(!figures.is_empty());
        self.tasks.root.set_visible(stage == Stage::Preparing);
        for ((caption, value), (name, content)) in self.values.iter().zip(figures) {
            caption.set_label(name);
            value.set_label(content);
        }
        self.stages.show(stage);
        let percent = now
            .fraction
            .map(|fraction| format!("{:.0}%", (fraction * 100.0).floor()));
        self.percent.set_label(&percent.unwrap_or_default());
        self.progress.show(now);
    }

    pub fn say(&self, text: &str) {
        self.progress.set_text(text);
    }

    /// Count the squares and name what is going on.
    pub fn follow(&self) {
        let (done, total) = self.board.count();
        self.count.set_label(&if total == 0 {
            String::new()
        } else {
            let (done, total) = (thousands(done as u64), thousands(total as u64));
            format!("{done} of {total} packages")
        });
        self.board.refresh();
        let working = self.board.working();
        self.working.set_label(&if working.is_empty() {
            " ".into() // keeps its height
        } else {
            format!("Now: {}", join_some(&working, 3))
        });
    }
}
