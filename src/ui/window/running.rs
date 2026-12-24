//! One task at a time, its limits, and what it uses.

use std::sync::Arc;
use std::time::Duration;

use gtk::{gio, gio::prelude::*, glib};

use super::Window;
use crate::changes::updater::{CoresChange, Updater};
use crate::config::choices;
use crate::structures::App;
use crate::ui::run_in_background;
use crate::utils::{Control, Error, Result, plural};

impl Window {
    /// An update, a change or a clean-up runs.
    pub fn busy(&self) -> bool {
        self.0.cleaning.get() || self.0.updater.borrow().is_some()
    }

    pub(super) fn updater(&self) -> Option<Arc<Updater>> {
        self.0.updater.borrow().clone()
    }

    /// The clean-up page and others that run without an `Updater` say so here.
    pub fn set_cleaning(&self, cleaning: bool) {
        self.0.cleaning.set(cleaning);
        self.sync_busy();
    }

    pub(super) fn sync_busy(&self) {
        let busy = self.busy();
        for page in self.0.tabs.pages() {
            page.set_busy(busy);
        }
    }

    /// Limits of the task that runs, or of the next one.
    pub fn control(&self) -> Control {
        self.0.control.borrow().clone()
    }

    /// A fresh control with the user's limits, for the task about to begin.
    pub fn new_control(&self) -> Control {
        let before = self.control();
        let control = Control::new(before.limit(), before.cores());
        self.0.control.replace(control.clone());
        control
    }

    /// Run a task on its own thread; false when something else runs.
    pub fn begin<T: Send + 'static>(
        &self,
        updater: Arc<Updater>,
        task: impl FnOnce() -> Result<T> + Send + 'static,
        on_finish: impl FnOnce(Result<T>) + 'static,
    ) -> bool {
        if self.busy() {
            return false;
        }
        self.0.updater.replace(Some(updater));
        self.0.usage.start();
        let to = self.clone();
        let pulse = glib::timeout_add_local(Duration::from_millis(120), move || {
            to.pulse();
            glib::ControlFlow::Continue
        });
        let to = self.clone();
        let usage = glib::timeout_add_seconds_local(1, move || {
            to.0.usage.update();
            glib::ControlFlow::Continue
        });
        self.sync_busy();
        self.look_for_newer(); // says what restarting means now
        // Closing the window lets the task clean up after itself.
        let hold = self.0.application.hold();
        let to = self.clone();
        run_in_background(task, move |result| {
            pulse.remove();
            usage.remove();
            to.finish(result, on_finish);
            drop(hold);
        });
        true
    }

    fn finish<T>(&self, result: Result<T>, on_finish: impl FnOnce(Result<T>)) {
        self.0.updater.take();
        if self.closed() {
            return;
        }
        self.0.usage.stop();
        self.sync_busy();
        self.look_for_newer();
        let background = &self.0.background;
        background.told.set(false);
        let failure = result.as_ref().err().cloned();
        on_finish(result);
        if self.away() && failure != Some(Error::Cancelled) {
            if !background.told.get() {
                let (title, text) = match &failure {
                    Some(error) => ("It did not work", error.to_string()),
                    None => ("Finished", "Open Nixbox to see the result.".into()),
                };
                self.announce(title, &text, gio::NotificationPriority::Normal);
                background.unseen.set(true);
            }
            if failure.is_some() {
                background.unseen.set(true);
            }
        }
        self.leave();
    }

    pub fn toggle_pause(&self, app: Option<&App>) {
        let updater = self.updater();
        let job = updater
            .as_ref()
            .zip(app)
            .and_then(|(updater, app)| updater.job(app));
        let control = job
            .as_ref()
            .map_or_else(|| self.control(), |job| job.control.clone());
        if control.paused() {
            control.resume();
        } else if let Some(updater) = updater.filter(|_| job.is_none()) {
            updater.pause(); // also a build
        } else {
            control.pause();
        }
    }

    /// Cancel what runs.
    pub fn cancel(&self) {
        if self.updater().is_some_and(|updater| updater.cancel()) {
            self.cancel_batch();
            for page in self.0.tabs.pages() {
                page.cancelling();
            }
            self.drop_question();
        }
    }

    /// `3.2 cores`: what the running task uses, "" while that is not known.
    pub fn cores_used(&self) -> String {
        self.0.usage.cores()
    }

    pub(super) fn limits_changed(&self) {
        let (limit, cores) = self.0.frame.limits.now();
        // A running download follows its limit right away.
        let control = self.control();
        control.set_limit(limit);
        control.set_cores(cores);
        if let Err(error) = choices::save_limits(&self.0.state, limit, cores) {
            let error = error.to_string();
            let reason = error.split(" (os error").next().unwrap_or_default();
            self.toast(&format!("The limits could not be saved: {reason}"));
        }
        // Not at every click of the + button: a running build starts again.
        if let Some(timer) = self.0.cores_timer.take() {
            timer.remove();
        }
        let to = self.clone();
        let timer = glib::timeout_add_local_once(Duration::from_millis(1500), move || {
            to.0.cores_timer.take();
            to.apply_cores(false);
        });
        self.0.cores_timer.replace(Some(timer));
    }

    fn apply_cores(&self, at_once: bool) {
        let Some(updater) = self.updater() else {
            return;
        };
        match updater.apply_cores(at_once) {
            None => (),
            Some(CoresChange::Restarted) => {
                let text = match self.control().cores() {
                    0 => "all cores".into(),
                    cores => format!("{cores} core{}", plural(cores as usize)),
                };
                self.toast(&format!("The build goes on with {text}"));
            }
            Some(CoresChange::After(name, time)) => {
                let minutes = time.as_secs_f64() / 60.0;
                let text = format!(
                    "{name} has been building for {minutes:.0} min. The new limit starts after it."
                );
                let toast = adw::Toast::builder()
                    .title(glib::markup_escape_text(&text))
                    .button_label("Start It Again Now")
                    .timeout(10)
                    .build();
                let to = self.clone();
                toast.connect_button_clicked(move |_| to.apply_cores(true));
                self.0.frame.toasts.add_toast(toast);
            }
        }
    }
}
