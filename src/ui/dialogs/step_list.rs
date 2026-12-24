use adw::prelude::*;

use crate::ui::{label, paragraph};

/// A step that people see of a change to the configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeStep {
    Finding,
    Downloading,
    Inspecting,
    Thinking,
    Trying,
    Proving,
    Building,
    Installing,
}

/// The steps of a change with their titles, in order.
pub type StepTitles = &'static [(ChangeStep, &'static str)];

struct Row {
    step: ChangeStep,
    mark: gtk::Stack,
    title: gtk::Label,
    note: gtk::Label,
    bar: gtk::ProgressBar,
}

impl Row {
    fn new(step: ChangeStep, title: &str, list: &gtk::Box) -> Self {
        let dot = gtk::Box::builder()
            .css_classes(["step-dot"])
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        let image = |icon: &str, class: &str| {
            let image = gtk::Image::from_icon_name(icon);
            image.add_css_class(class);
            image
        };
        let mark = gtk::Stack::builder()
            .valign(gtk::Align::Start)
            .width_request(20)
            .height_request(20)
            .build();
        mark.add_named(&dot, Some("waiting"));
        mark.add_named(&adw::Spinner::new(), Some("running"));
        mark.add_named(&image("object-select-symbolic", "success"), Some("done"));
        mark.add_named(&image("dialog-error-symbolic", "error"), Some("failed"));

        let title = label(title, &[]);
        title.set_hexpand(true);
        let note = paragraph("", &["dim-label", "caption", "numbers"]);
        note.set_visible(false);
        let bar = gtk::ProgressBar::builder()
            .visible(false)
            .margin_top(4)
            .build();
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .build();
        text.append(&title);
        text.append(&note);
        text.append(&bar);

        let row = gtk::Box::builder().spacing(12).build();
        row.append(&mark);
        row.append(&text);
        list.append(&row);
        Self {
            step,
            mark,
            title,
            note,
            bar,
        }
    }
}

/// A list of steps; the running one has a spinner and a line of text.
pub struct StepList {
    pub root: gtk::Box,
    rows: Vec<Row>,
}

impl StepList {
    pub fn new(steps: StepTitles) -> Self {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(14)
            .build();
        let rows = steps
            .iter()
            .map(|(step, title)| Row::new(*step, title, &root))
            .collect();
        Self { root, rows }
    }

    pub fn has(&self, step: ChangeStep) -> bool {
        self.rows.iter().any(|row| row.step == step)
    }

    /// Everything before this step is done. A step that is not listed changes
    /// nothing.
    pub fn go(&self, step: ChangeStep, note: &str, fraction: Option<f64>) {
        let Some(place) = self.rows.iter().position(|row| row.step == step) else {
            return;
        };
        for (number, row) in self.rows.iter().enumerate() {
            let (mark, classes): (_, &[&str]) = match number.cmp(&place) {
                std::cmp::Ordering::Less => ("done", &[]),
                std::cmp::Ordering::Equal => ("running", &["app-name"]),
                std::cmp::Ordering::Greater => ("waiting", &["dim-label"]),
            };
            row.mark.set_visible_child_name(mark);
            row.title.set_css_classes(classes);
            row.note.set_visible(number == place && !note.is_empty());
            row.bar.set_visible(number == place && fraction.is_some());
        }
        self.rows[place].note.set_label(note);
        if let Some(fraction) = fraction {
            self.rows[place].bar.set_fraction(fraction.min(1.0));
        }
    }

    pub fn finish(&self) {
        for row in &self.rows {
            row.mark.set_visible_child_name("done");
            row.title.set_css_classes(&[]);
            row.note.set_visible(false);
            row.bar.set_visible(false);
        }
    }

    /// The running step did not work.
    pub fn fail(&self) {
        let running = |row: &&Row| row.mark.visible_child_name().as_deref() == Some("running");
        if let Some(row) = self.rows.iter().find(running) {
            row.mark.set_visible_child_name("failed");
        }
    }
}
