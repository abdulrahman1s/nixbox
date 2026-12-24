use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::glib;

use crate::structures::{Assistant, Event};
use crate::ui::dialogs::{ChangeStep, StepList, StepTitles, Thoughts};

/// A running change: its steps, and what the assistant does.
pub struct ChangeProgress {
    pub root: gtk::Box,
    steps: StepList,
    thoughts: Rc<Thoughts>,
    assistant: &'static str,
    /// Shows that a silent assistant is still at it.
    clock: RefCell<Option<glib::SourceId>>,
    /// When it began to think, and the words for it.
    since: Cell<Instant>,
    note: RefCell<String>,
}

impl ChangeProgress {
    pub fn new(steps: StepTitles, assistant: Option<Assistant>) -> Rc<Self> {
        let (list, thoughts) = (StepList::new(steps), Thoughts::new());
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .build();
        root.append(&list.root);
        root.append(&thoughts.root);
        if let Some((step, _)) = steps.first() {
            list.go(*step, "", None);
        }
        Rc::new(Self {
            root,
            steps: list,
            thoughts,
            assistant: assistant.map_or("", Assistant::name),
            clock: RefCell::new(None),
            since: Cell::new(Instant::now()),
            note: RefCell::new(String::new()),
        })
    }

    pub fn show(self: &Rc<Self>, event: &Event) {
        let (step, note, fraction) = match event {
            Event::Ai(part, text) => {
                let heading = format!("What {} is doing", self.assistant);
                self.thoughts.heading.set_label(&heading);
                self.thoughts.add(self.assistant, *part, text);
                return;
            }
            Event::Thinking(attempt) => return self.think(self.describe_thinking(*attempt)),
            Event::Comparing(name) => {
                return self.think(format!(
                    "{name} compares what it may use with what it needs"
                ));
            }
            Event::Downloading(_, progress) => {
                let total = progress.total.filter(|total| *total > 0);
                let fraction = total.map(|total| progress.done as f64 / total as f64);
                (ChangeStep::Downloading, progress.describe(), fraction)
            }
            Event::Finding => (ChangeStep::Finding, String::new(), None),
            Event::Found(name) => (ChangeStep::Finding, format!("Found {name}"), None),
            Event::Inspecting => (ChangeStep::Inspecting, String::new(), None),
            Event::Trying(_) => (
                ChangeStep::Trying,
                "It runs in its sandbox on a hidden screen, so nothing opens here.".into(),
                None,
            ),
            Event::Proving => (
                if self.steps.has(ChangeStep::Proving) {
                    ChangeStep::Proving
                } else {
                    ChangeStep::Building
                },
                "Making sure no other app is affected…".into(),
                None,
            ),
            Event::Building(_) => (ChangeStep::Building, String::new(), None),
            Event::Asking => (ChangeStep::Building, "Waiting for your answer".into(), None),
            Event::Installing => (
                ChangeStep::Installing,
                "Enter your password if asked".into(),
                None,
            ),
            _ => return,
        };
        self.stop_clock();
        self.steps.go(step, &note, fraction);
    }

    fn describe_thinking(&self, attempt: Option<(usize, usize)>) -> String {
        let name = self.assistant;
        if !self.steps.has(ChangeStep::Thinking) {
            return format!("{name} is working out the edit");
        }
        match attempt {
            Some((attempt, most)) if attempt > 1 => format!(
                "The last try did not work, so {name} is correcting it (try {attempt} of {most})"
            ),
            _ => format!("{name} is writing it"),
        }
    }

    fn think(self: &Rc<Self>, note: String) {
        self.stop_clock();
        self.note.replace(note);
        self.since.set(Instant::now());
        self.tick();
        let clock = glib::timeout_add_local(
            Duration::from_secs(1),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    this.tick();
                    glib::ControlFlow::Continue
                }
            ),
        );
        self.clock.replace(Some(clock));
    }

    fn tick(&self) {
        let seconds = self.since.get().elapsed().as_secs();
        let step = if self.steps.has(ChangeStep::Thinking) {
            ChangeStep::Thinking
        } else {
            ChangeStep::Proving
        };
        let note = format!(
            "{} · {}:{:02}",
            self.note.borrow(),
            seconds / 60,
            seconds % 60
        );
        self.steps.go(step, &note, None);
    }

    fn stop_clock(&self) {
        if let Some(clock) = self.clock.take() {
            clock.remove();
        }
    }

    pub fn end(&self, worked: bool) {
        self.stop_clock();
        self.thoughts.paint();
        if worked {
            self.steps.finish();
        } else {
            self.steps.fail();
        }
    }
}

impl Drop for ChangeProgress {
    fn drop(&mut self) {
        self.stop_clock();
    }
}
