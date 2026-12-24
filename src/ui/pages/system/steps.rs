use std::cell::Cell;

use gtk::prelude::*;

use crate::structures::{STEPS, Step};
use crate::ui::label;
use crate::ui::pages::parts::{column, dim_image};

/// The parts of an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    Preparing,
    Downloading,
    Building,
    Installing,
}

const STAGES: [(Stage, &str); 4] = [
    (Stage::Preparing, "Prepare"),
    (Stage::Downloading, "Download"),
    (Stage::Building, "Build"),
    (Stage::Installing, "Install"),
];

/// Where the update is.
pub struct StageRow {
    pub root: gtk::Box,
    marks: Vec<(gtk::Label, gtk::Label)>,
}

impl StageRow {
    pub fn new() -> Self {
        let root = gtk::Box::builder().spacing(8).build();
        let mut marks = Vec::new();
        for (_, name) in STAGES {
            if !marks.is_empty() {
                let line = gtk::Separator::builder()
                    .hexpand(true)
                    .valign(gtk::Align::Start)
                    .margin_top(12)
                    .build();
                root.append(&line);
            }
            let mark = gtk::Label::builder()
                .css_classes(["step"])
                .halign(gtk::Align::Center)
                .build();
            let text = label(name, &["dim-label"]);
            text.set_xalign(0.5);
            let stage = column(4);
            stage.append(&mark);
            stage.append(&text);
            root.append(&stage);
            marks.push((mark, text));
        }
        Self { root, marks }
    }

    pub fn show(&self, now: Stage) {
        for (number, ((stage, _), (mark, text))) in STAGES.iter().zip(&self.marks).enumerate() {
            let classes: &[&str] = if *stage < now {
                mark.set_label("✓");
                &["step", "step-done"]
            } else {
                mark.set_label(&(number + 1).to_string());
                if *stage == now {
                    &["step", "step-now"]
                } else {
                    &["step"]
                }
            };
            mark.set_css_classes(classes);
            text.set_css_classes(if *stage == now {
                &["app-name"]
            } else {
                &["dim-label"]
            });
        }
    }
}

struct TaskRow {
    mark: gtk::Stack,
    name: gtk::Label,
    text: gtk::Label,
}

/// What Prepare consists of: done, running with its numbers, or to come.
pub struct TaskList {
    pub root: gtk::Box,
    rows: Vec<TaskRow>,
    step: Cell<Option<Step>>,
}

impl TaskList {
    pub fn new() -> Self {
        let root = column(8);
        let make = |title: &str| {
            let mark = gtk::Stack::builder()
                .valign(gtk::Align::Center)
                .width_request(16)
                .height_request(16)
                .build();
            let done = gtk::Image::builder()
                .icon_name("object-select-symbolic")
                .css_classes(["success"])
                .build();
            mark.add_named(&dim_image("content-loading-symbolic"), Some("waiting"));
            mark.add_named(&adw::Spinner::new(), Some("running"));
            mark.add_named(&done, Some("done"));
            let (name, text) = (label(title, &[]), label("", &["dim-label", "numbers"]));
            text.set_xalign(1.0);
            text.set_hexpand(true);
            let row = gtk::Box::builder().spacing(10).build();
            row.append(&mark);
            row.append(&name);
            row.append(&text);
            root.append(&row);
            TaskRow { mark, name, text }
        };
        let rows = STEPS.iter().map(|(_, title, _)| make(title)).collect();
        Self {
            root,
            rows,
            step: Cell::default(),
        }
    }

    pub fn start(&self) {
        self.step.set(None);
        for row in &self.rows {
            row.text.set_label("");
        }
    }

    pub fn show(&self, step: Step, detail: &str) {
        let changed = self.step.replace(Some(step)) != Some(step);
        let now = STEPS.iter().position(|(other, _, _)| *other == step);
        let now = now.unwrap_or(0);
        for (place, row) in self.rows.iter().enumerate() {
            let (mark, classes): (&str, &[&str]) = match place.cmp(&now) {
                std::cmp::Ordering::Less => ("done", &["dim-label"]),
                std::cmp::Ordering::Equal => ("running", &["app-name"]),
                std::cmp::Ordering::Greater => ("waiting", &["dim-label"]),
            };
            if changed {
                row.mark.set_visible_child_name(mark);
                row.name.set_css_classes(classes);
            }
            if place > now {
                row.text.set_label("");
            } else if place == now && !detail.is_empty() {
                row.text.set_label(detail);
            }
        }
    }
}
