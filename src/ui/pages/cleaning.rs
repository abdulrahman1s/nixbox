//! What the pages have in common that look for something to delete, and delete it.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;

use crate::nix::cleanup::{self, CleanupJob, CleanupPhase};
use crate::structures::CleanupItem;
use crate::ui::pages::parts::column;
use crate::ui::{
    ProgressRow, Shown, Window, clear, hero, page_box, run_in_background, scrolled,
};
use crate::utils::{Error, Result, human_size, human_size_or, thousands};

/// The words, how far it is, and whether it can be stopped.
fn describe(job: &CleanupJob) -> (String, Option<f64>, bool) {
    if job.stopped() {
        return ("Stopping…".into(), None, false);
    }
    match job.phase() {
        CleanupPhase::Password => return ("Waiting for your password…".into(), None, false),
        CleanupPhase::Searching => return ("Finding what is unused…".into(), None, true),
        CleanupPhase::Folders => return ("Deleting files…".into(), None, false),
        CleanupPhase::Deleting => (),
    }
    let (deleted, total) = (job.deleted(), job.total);
    let mut parts = vec![if total > 0 {
        format!("{} of {} packages", thousands(deleted), thousands(total))
    } else {
        format!("{} packages deleted", thousands(deleted))
    }];
    let freed = job.freed();
    if freed > 0 {
        parts.push(format!("{} freed", human_size(freed)));
    }
    if total > 0 && deleted >= total {
        parts.push("finishing…".into());
    } else if let Some(seconds) = job.seconds_left() {
        parts.push(match (seconds / 60.0).round_ties_even() {
            0.0 => "less than a minute left".into(),
            1.0 => "about 1 minute left".into(),
            minutes => format!("about {minutes} minutes left"),
        });
    }
    let fraction = (total > 0).then(|| deleted as f64 / total as f64);
    (parts.join(" · "), fraction, true)
}

/// Looks for a `T`, shows it, and cleans.
pub struct Cleaner<T>(Rc<Inner<T>>);

struct Inner<T> {
    window: Window,
    root: gtk::Box,
    content: gtk::Box,
    /// Said while there is nothing to show yet.
    looking: &'static str,
    find: fn() -> Result<T>,
    show: OnceCell<Box<dyn Fn(&Rc<T>)>>,
    found: RefCell<Option<Rc<T>>>,
    loaded: Cell<bool>,
    working: Cell<bool>,
    /// Number of the last search.
    asked: Cell<u32>,
}

impl<T> Clone for Cleaner<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: PartialEq + Send + 'static> Cleaner<T> {
    /// `find` runs on its own thread.
    pub fn new(window: &Window, looking: &'static str, find: fn() -> Result<T>) -> Self {
        let (root, content) = (column(0), page_box());
        let port = scrolled(&content);
        port.set_vexpand(true);
        root.append(&port);
        Self(Rc::new(Inner {
            window: window.clone(),
            root,
            content,
            looking,
            find,
            show: OnceCell::new(),
            found: RefCell::default(),
            loaded: Cell::default(),
            working: Cell::default(),
            asked: Cell::default(),
        }))
    }

    /// What fills the empty `content`.
    pub fn connect_found(&self, show: impl Fn(&Rc<T>) + 'static) {
        let _ = self.0.show.set(Box::new(show));
    }

    pub fn root(&self) -> &gtk::Box {
        &self.0.root
    }

    pub fn content(&self) -> &gtk::Box {
        &self.0.content
    }

    pub fn window(&self) -> &Window {
        &self.0.window
    }

    /// What is shown.
    pub fn found(&self) -> Option<Rc<T>> {
        self.0.found.borrow().clone()
    }

    pub fn loaded(&self) -> bool {
        self.0.loaded.get()
    }

    pub fn working(&self) -> bool {
        self.0.working.get()
    }

    pub fn refresh(&self) {
        let inner = &self.0;
        inner.loaded.set(true);
        if self.working() {
            return;
        }
        let asked = inner.asked.get() + 1;
        inner.asked.set(asked);
        if self.found().is_none() {
            clear(&inner.content);
            inner
                .content
                .append(&hero(inner.looking, "This takes a few seconds", &[]));
        }
        let page = self.clone();
        run_in_background(inner.find, move |result| page.finish_search(asked, result));
    }

    fn finish_search(&self, asked: u32, result: Result<T>) {
        let inner = &self.0;
        // A cleanup that started meanwhile makes the answer an old one.
        if asked != inner.asked.get() || self.working() {
            return;
        }
        match result {
            Err(error) => {
                inner.found.take();
                clear(&inner.content);
                inner
                    .content
                    .append(&hero("Could not check the disk", &error.to_string(), &[]));
            }
            Ok(found) if self.found().is_some_and(|shown| *shown == found) => (),
            Ok(found) => {
                let found = Rc::new(found);
                inner.found.replace(Some(found.clone()));
                clear(&inner.content);
                if let Some(show) = inner.show.get() {
                    show(&found);
                }
            }
        }
    }

    /// False when something else runs.
    pub fn clean(&self, item: CleanupItem, heading: &str) -> bool {
        let inner = &self.0;
        if inner.window.busy() || inner.working.replace(true) {
            return false;
        }
        inner.found.take();
        clear(&inner.content);
        inner.content.append(&hero(
            heading,
            "Stopping keeps what is already freed. You can close the window; it goes on in the background.",
            &[],
        ));
        inner.window.set_cleaning(true);

        let job = Arc::new(CleanupJob::new(item.count));
        let stop = job.clone();
        let row = ProgressRow::new(|| (), move || stop.stop());
        inner.content.append(&row.root);
        let (watched, shown) = (job.clone(), row);
        let pulse = move || {
            let (text, fraction, stoppable) = describe(&watched);
            shown.show(&Shown {
                stoppable,
                ..Shown::new(&text, fraction)
            });
        };
        pulse();
        let timer = glib::timeout_add_local(Duration::from_millis(200), move || {
            pulse();
            glib::ControlFlow::Continue
        });

        let (page, done) = (self.clone(), job.clone());
        run_in_background(
            move || cleanup::clean(&item, &job).map_err(Error::new),
            move |result| {
                timer.remove();
                page.finish_cleaning(result, done.stopped());
            },
        );
        true
    }

    fn finish_cleaning(&self, result: Result<Option<u64>>, stopped: bool) {
        let window = &self.0.window;
        self.0.working.set(false);
        window.set_cleaning(false);
        match result {
            Err(error) => window.show_error(&error, "Cleaning failed"),
            Ok(None) => window.toast("Cancelled. Nothing was cleaned."),
            Ok(Some(freed)) => window.toast(&format!(
                "{}{} freed.",
                if stopped { "Stopped. " } else { "" },
                human_size_or(freed, "Nothing")
            )),
        }
        window.leave();
        self.refresh();
    }
}
