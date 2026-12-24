//! The window: its tabs, the updates of apps, and the one task at a time.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use crate::changes::updater::Updater;
use crate::structures::{App, AppStatus, Confirm, Proposal, SystemStatus};
use crate::utils::{Control, Error, Result};

/// The window. Clones are the same window.
#[derive(Clone)]
pub struct Window(Rc<Inner>);

struct Inner {}

impl Window {
    /// To present dialogs on.
    pub fn widget(&self) -> &adw::ApplicationWindow {
        todo!()
    }

    pub fn repo(&self) -> &Path {
        todo!()
    }

    /// The apps as they were at the last check.
    pub fn statuses(&self) -> Vec<AppStatus> {
        todo!()
    }

    /// What the system page found, for the security page.
    pub fn system_status(&self) -> Option<SystemStatus> {
        todo!()
    }

    /// An update, a change or a clean-up runs.
    pub fn busy(&self) -> bool {
        todo!()
    }

    /// The running task is an update of apps, which more apps can join.
    pub fn updating_apps(&self) -> bool {
        todo!()
    }

    /// The clean-up page and others that run without an `Updater` say so here.
    pub fn set_cleaning(&self, _cleaning: bool) {
        todo!()
    }

    /// Limits of the task that runs, or of the next one.
    pub fn control(&self) -> Control {
        todo!()
    }

    /// A fresh control with the user's limits, for the task about to begin.
    pub fn new_control(&self) -> Control {
        todo!()
    }

    /// Run a task on its own thread; false when something else runs.
    pub fn begin<T: Send + 'static>(
        &self,
        _updater: Arc<Updater>,
        _task: impl FnOnce() -> Result<T> + Send + 'static,
        _on_finish: impl FnOnce(Result<T>) + 'static,
    ) -> bool {
        todo!()
    }

    /// Update apps, along with those already on their way.
    pub fn start(&self, _apps: Vec<Arc<App>>) {
        todo!()
    }

    pub fn toggle_pause(&self, _app: Option<&App>) {
        todo!()
    }

    /// Cancel what runs.
    pub fn cancel(&self) {
        todo!()
    }

    /// What a worker thread calls to ask the user; it waits for the answer.
    pub fn confirm(&self) -> Confirm {
        todo!()
    }

    /// Answer an open question with no, so that a cancelled task ends.
    pub fn drop_question(&self) {
        todo!()
    }

    /// Ask from the main thread.
    pub fn dialog(
        &self,
        _question: &Proposal,
        _destructive: bool,
        _on_answer: impl Fn(bool) + 'static,
    ) -> adw::AlertDialog {
        todo!()
    }

    pub fn show_error(&self, _error: &Error, _heading: &str) {
        todo!()
    }

    pub fn toast(&self, _text: &str) {
        todo!()
    }

    /// `apps`, `discover`, `permissions`, `system`, `security`, `sizes`,
    /// `generations` or `clean`.
    pub fn show_page(&self, _name: &str) {
        todo!()
    }

    /// Bring the dot on the security tab up to date.
    pub fn security_news(&self) {
        todo!()
    }

    /// An app was added or removed.
    pub fn changed_apps(&self) {
        todo!()
    }

    /// `3.2 cores`: what the running task uses.
    pub fn cores_used(&self) -> String {
        todo!()
    }

    /// Quit once a hidden window has nothing left to do or to show.
    pub fn leave(&self) {
        todo!()
    }
}

/// Text that can be unfolded, such as a log.
pub fn details(_title: &str, _content: &str) -> gtk::Expander {
    todo!()
}
