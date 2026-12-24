//! Going on without a window, and making room for a newer program.

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};

use super::Window;
use crate::ui::installed_program;

/// Closed while something runs: the window hides, the work goes on.
#[derive(Default)]
pub(super) struct Background {
    /// Hidden. Worker threads look at it too.
    pub(super) away: Arc<AtomicBool>,
    /// It has something to show once it is opened.
    pub(super) unseen: Cell<bool>,
    /// The end of the last task was announced.
    pub(super) told: Cell<bool>,
    closed: Cell<bool>,
}

/// There is only one, which each new one replaces.
const NOTIFICATION: &str = "state";

impl Window {
    pub(super) fn away(&self) -> bool {
        self.0.background.away.load(SeqCst)
    }

    /// For good: only the last steps of a task still run.
    pub fn closed(&self) -> bool {
        self.0.background.closed.get()
    }

    pub(super) fn follow_close(&self) {
        let widget = &self.0.widget;
        let to = self.clone();
        widget.connect_close_request(move |_| {
            if !to.busy() {
                return glib::Propagation::Proceed;
            }
            to.hide();
            glib::Propagation::Stop
        });
        let to = self.clone();
        widget.connect_destroy(move |_| to.0.background.closed.set(true));
        // The part of the window that holds the dialogs listens too, and closes
        // the open dialog instead, which would cancel its task. It connects when
        // it gets its window, so taken out and put back it is asked after us.
        if let Some(dialogs) = widget.first_child() {
            dialogs.unparent();
            dialogs.set_parent(widget);
        }
    }

    fn hide(&self) {
        if !self.0.background.away.swap(true, SeqCst) {
            self.0.widget.set_visible(false);
            self.announce(
                "Going on in the background",
                "Open Nixbox to see the progress or to cancel.",
                gio::NotificationPriority::Normal,
            );
        }
    }

    /// The app was opened, again or for the first time.
    pub fn come_back(&self) {
        self.0.background.away.store(false, SeqCst);
        self.0.background.unseen.set(false);
        self.0.application.withdraw_notification(NOTIFICATION);
        self.look_for_newer();
        self.0.widget.present();
    }

    /// One notification at a time; clicking it opens the window.
    pub(super) fn announce(&self, title: &str, text: &str, priority: gio::NotificationPriority) {
        self.0.background.told.set(true);
        let note = gio::Notification::new(title);
        note.set_body(Some(text));
        note.set_icon(&gio::ThemedIcon::new("system-software-install"));
        note.set_priority(priority);
        note.set_default_action("app.show");
        self.0
            .application
            .send_notification(Some(NOTIFICATION), &note);
    }

    /// Quit once a hidden window has nothing left to do or to show.
    pub fn leave(&self) {
        if !self.away() {
            return;
        }
        let to = self.clone();
        // After the last notification is out.
        glib::timeout_add_seconds_local_once(2, move || {
            let waiting = to.busy()
                || to.0.background.unseen.get()
                || to.0.checking.get()
                || !to.0.batch.borrow().queue.is_empty();
            if to.away() && !waiting {
                to.0.widget.destroy();
            }
        });
    }

    /// The session ends: stop what can be stopped, and quit.
    pub fn end(&self) {
        let stopped = self.updater().is_none_or(|updater| updater.cancel());
        if self.0.cleaning.get() || !stopped {
            return;
        }
        self.drop_queue();
        self.drop_question();
        self.0.widget.destroy();
    }

    pub(super) fn look_for_newer(&self) {
        let banner = &self.0.frame.newer;
        banner.set_title(if self.updater().is_some() {
            "A newer Nixbox is installed. Restarting stops the update, but keeps what was downloaded."
        } else {
            "A newer Nixbox is installed"
        });
        let installed = installed_program();
        banner.set_revealed(installed.is_some() && installed != self.0.program.started);
    }

    pub(super) fn restart(&self) {
        let installing = self.updater().is_some_and(|updater| updater.installing());
        if self.0.cleaning.get() || installing {
            self.toast("This has to finish first");
            return;
        }
        self.0.frame.newer.set_revealed(false);
        self.cancel();
        let to = self.clone();
        glib::timeout_add_local(Duration::from_millis(100), move || {
            if to.busy() {
                return glib::ControlFlow::Continue; // until the update has stopped
            }
            to.0.program.next.replace(installed_program());
            to.0.widget.destroy();
            glib::ControlFlow::Break
        });
    }
}
