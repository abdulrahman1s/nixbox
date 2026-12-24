//! What every dialog shares that changes the configuration.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use adw::prelude::*;
use gtk::glib;

use crate::changes::changer::Change;
use crate::changes::machine::RealMachine;
use crate::changes::updater::Updater;
use crate::nix::root::PKEXEC;
use crate::structures::{Assistant, ChangeResult, Confirm, Event};
use crate::ui::dialogs::{ChangeProgress, StepTitles};
use crate::ui::{Window, clear, details, events_to, label, page_box, paragraph, text_button};
use crate::utils::{Error, Result};

/// A handler that does nothing once `owner` is gone. Widgets keep their
/// handlers, so a strong reference in one would keep the dialog for ever.
pub fn weakly<T: 'static, F: Fn(&Rc<T>) + 'static>(
    owner: &Weak<T>,
    act: F,
) -> impl Fn() + 'static + use<T, F> {
    let owner = owner.clone();
    move || {
        if let Some(owner) = owner.upgrade() {
            act(&owner);
        }
    }
}

/// What to show while something runs.
pub struct Plan {
    pub steps: StepTitles,
    pub assistant: Option<Assistant>,
    /// It only reads, so the list of apps stays the same.
    pub only_asks: bool,
    /// Leads back to the form after a failure.
    pub back: Option<gtk::Button>,
}

/// Runs a change and shows its steps. Closing it cancels.
pub struct ChangeDialog {
    pub dialog: adw::Dialog,
    pub window: Window,
    pub body: gtk::Box,
    actions: gtk::Box,
    /// Scroll to the end, where the result is: the steps can fill the dialog.
    ended: Cell<bool>,
    /// None when nothing runs.
    running: RefCell<Option<Arc<Updater>>>,
}

impl ChangeDialog {
    pub fn new(window: &Window, title: &str, height: i32) -> Rc<Self> {
        let body = page_box();
        body.set_margin_start(24);
        body.set_margin_end(24);
        let port = gtk::ScrolledWindow::builder()
            .child(&body)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let actions = gtk::Box::builder()
            .spacing(10)
            .halign(gtk::Align::Center)
            .margin_top(10)
            .margin_bottom(14)
            .build();
        let view = adw::ToolbarView::builder().content(&port).build();
        view.add_top_bar(&adw::HeaderBar::new());
        view.add_bottom_bar(&actions);
        let dialog = adw::Dialog::builder()
            .title(title)
            .content_width(580)
            .content_height(height)
            .child(&view)
            .build();

        let this = Rc::new(Self {
            dialog,
            window: window.clone(),
            body,
            actions,
            ended: Cell::new(false),
            running: RefCell::new(None),
        });
        port.vadjustment().connect_changed(glib::clone!(
            #[weak]
            this,
            move |place| {
                if this.ended.get() {
                    // Now it would be set back to where it was.
                    let place = place.clone();
                    glib::idle_add_local_once(move || place.set_value(place.upper()));
                }
            }
        ));
        this.dialog.connect_close_attempt(glib::clone!(
            #[weak]
            this,
            move |_| this.cancel()
        ));
        this
    }

    /// Open it. `owner` lives until it is closed.
    pub fn present<T: 'static>(&self, owner: &Rc<T>) {
        let owner = RefCell::new(Some(owner.clone()));
        self.dialog.connect_closed(move |_| drop(owner.take()));
        self.dialog.present(Some(self.window.widget()));
    }

    pub fn close(&self) {
        self.dialog.close();
    }

    pub fn set_body(&self, widgets: &[gtk::Widget]) {
        self.ended.set(false);
        clear(&self.body);
        for widget in widgets {
            self.body.append(widget);
        }
    }

    pub fn set_buttons(&self, buttons: &[&gtk::Button]) {
        clear(&self.actions);
        for button in buttons {
            self.actions.append(*button);
        }
    }

    /// The only button once everything is done.
    pub fn show_done(self: &Rc<Self>) {
        let done = text_button(
            "Done",
            &["pill", "suggested-action"],
            weakly(&Rc::downgrade(self), |this| this.close()),
        );
        self.set_buttons(&[&done]);
    }

    /// Say how it ended, below the steps.
    pub fn show_result(self: &Rc<Self>, title: &str, text: &str) {
        self.ended.set(true);
        let title = paragraph(title, &["title-2"]);
        title.set_margin_top(6);
        self.body.append(&title);
        self.body.append(&paragraph(text, &["dim-label"]));
        self.show_done();
    }

    pub fn run_change(
        self: &Rc<Self>,
        plan: Plan,
        change: Box<dyn Change>,
        on_done: impl FnOnce(ChangeResult) + 'static,
    ) {
        self.run(
            plan,
            move |updater, confirm| change.run(updater, confirm),
            on_done,
        );
    }

    pub fn run<T: Send + 'static>(
        self: &Rc<Self>,
        plan: Plan,
        task: impl FnOnce(Arc<Updater>, Confirm) -> Result<T> + Send + 'static,
        on_done: impl FnOnce(T) + 'static,
    ) {
        if self.window.busy() {
            return self.show_busy();
        }
        let progress = ChangeProgress::new(plan.steps, plan.assistant);
        self.set_body(&[progress.root.clone().upcast()]);
        let cancel = text_button(
            "Cancel",
            &["pill"],
            weakly(&Rc::downgrade(self), |this| this.cancel()),
        );
        self.set_buttons(&[&cancel]);

        let emit = events_to(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            progress,
            move |event| {
                if this.running.borrow().is_none() {
                    return; // the last ones can come after the result
                }
                if event == Event::Installing {
                    this.set_buttons(&[]);
                }
                progress.show(&event);
            }
        ));
        let updater = Updater::new(
            self.window.repo().into(),
            self.window.state().into(),
            self.window.new_control(),
            Arc::new(RealMachine),
            emit,
        );
        let updater = Arc::new(updater.privileged(&[PKEXEC]));
        self.running.replace(Some(updater.clone()));
        self.dialog.set_can_close(false);

        let (this, confirm, given) = (self.clone(), self.window.confirm(), updater.clone());
        let (back, only_asks) = (plan.back, plan.only_asks);
        let begun = self.window.begin(
            updater,
            move || task(given, confirm),
            move |result| {
                this.running.replace(None);
                this.dialog.set_can_close(true);
                progress.end(result.is_ok());
                let changed = result.as_ref().map_or_else(was_installed, |_| true);
                match result {
                    Ok(result) => on_done(result),
                    Err(error) => this.show_failure(&error, back.as_ref()),
                }
                if changed && !only_asks {
                    this.window.changed_apps();
                }
            },
        );
        if !begun {
            self.running.replace(None);
            self.dialog.set_can_close(true);
            self.show_busy();
        }
    }

    fn cancel(&self) {
        let running = self.running.borrow().clone();
        let Some(updater) = running else {
            self.dialog.set_can_close(true);
            self.dialog.close();
            return;
        };
        if updater.cancel() {
            self.window.drop_question();
            clear(&self.actions);
            self.actions.append(&label("Cancelling…", &["dim-label"]));
        } else {
            self.window
                .toast("Too late to cancel, it is being installed.");
        }
    }

    fn show_failure(self: &Rc<Self>, error: &Error, back: Option<&gtk::Button>) {
        if *error == Error::Cancelled {
            self.close();
            self.window.toast("Cancelled. Nothing was changed.");
            return;
        }
        self.ended.set(true);
        self.body.append(&paragraph(&error.to_string(), &[]));
        if !error.details().is_empty() {
            self.body.append(&details("Details", error.details()));
        }
        let close = text_button(
            "Close",
            &["pill"],
            weakly(&Rc::downgrade(self), |this| this.close()),
        );
        let buttons: Vec<&gtk::Button> = back.into_iter().chain([&close]).collect();
        self.set_buttons(&buttons);
    }

    fn show_busy(self: &Rc<Self>) {
        let hint = "Wait until the current update is finished, then try again.";
        self.set_body(&[
            paragraph("Something else is running", &["title-2"]).upcast(),
            paragraph(hint, &["dim-label"]).upcast(),
        ]);
        let close = text_button(
            "Close",
            &["pill"],
            weakly(&Rc::downgrade(self), |this| this.close()),
        );
        self.set_buttons(&[&close]);
    }
}

/// Whether the system changed although something went wrong afterwards.
fn was_installed(error: &Error) -> bool {
    matches!(error, Error::Unclean { .. }) || error.to_string().starts_with("Installed")
}
