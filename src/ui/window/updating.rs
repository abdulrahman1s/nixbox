//! Updating apps: which take part, and what each is doing.

use std::sync::Arc;

use super::Window;
use super::batch::{AppStage, Phase, describe, install_question, updated_names};
use crate::changes::machine::RealMachine;
use crate::changes::updater::Updater;
use crate::nix::root::PKEXEC;
use crate::structures::{App, Event, Transfer, UpdatePlan};
use crate::ui::{Shown, events_to};
use crate::utils::{Error, Result};

impl Window {
    /// The running task is an update of apps, which more apps can join.
    pub fn updating_apps(&self) -> bool {
        self.0.batch.borrow().running
    }

    /// Update apps, along with those already on their way.
    pub fn start(&self, mut apps: Vec<Arc<App>>) {
        if self.busy() && !self.updating_apps() {
            return;
        }
        apps.retain(|app| !self.0.batch.borrow().holds(app));
        if apps.is_empty() {
            return;
        }
        if self.0.checking.get() {
            // Starts as soon as the check is over.
            for row in apps.iter().filter_map(|app| self.0.list.row(app)) {
                row.show_progress(&Shown::new("Starting…", Some(0.0)));
            }
            self.0.batch.borrow_mut().queue.extend(apps);
            return;
        }
        if self.updating_apps() {
            let updater = self.updater();
            for app in apps {
                let joined = updater.as_ref().is_some_and(|updater| updater.add(&app));
                let mut batch = self.0.batch.borrow_mut();
                if joined {
                    batch.active.push((app, AppStage::Waiting));
                } else {
                    batch.queue.push(app);
                }
            }
            self.pulse();
            return;
        }
        self.begin_batch(apps);
    }

    fn begin_batch(&self, apps: Vec<Arc<App>>) {
        let to = self.clone();
        let updater = Updater::new(
            self.0.repo.clone(),
            self.0.state.clone(),
            self.new_control(),
            Arc::new(RealMachine),
            events_to(move |event| to.show_event(event)),
        );
        let updater = Arc::new(updater.privileged(&[PKEXEC]));
        {
            let mut batch = self.0.batch.borrow_mut();
            batch.active = apps
                .iter()
                .map(|app| (app.clone(), AppStage::Waiting))
                .collect();
            batch.phase = None;
            batch.running = true;
        }
        let (worker, away) = (updater.clone(), self.0.background.away.clone());
        let (confirm, to) = (self.confirm(), self.clone());
        let begun = self.begin(
            updater,
            move || {
                worker.update(&apps, &|plan| {
                    let away = away.load(std::sync::atomic::Ordering::SeqCst);
                    install_question(plan, away).is_none_or(|question| confirm(&question))
                })
            },
            move |result| to.show_updated(result),
        );
        if begun {
            self.pulse();
        } else {
            self.end_batch();
        }
    }

    /// Several times a second while something runs.
    pub(super) fn pulse(&self) {
        let (active, queue, phase) = {
            let batch = self.0.batch.borrow();
            (batch.active.clone(), batch.queue.clone(), batch.phase)
        };
        for (app, stage) in active {
            if let Some((row, shown)) = self.0.list.row(&app).zip(describe(stage, phase)) {
                row.show_progress(&shown);
            }
        }
        for row in queue.iter().filter_map(|app| self.0.list.row(app)) {
            row.show_progress(&Shown::new("Next, after this installation", Some(0.0)));
        }
        for page in self.0.tabs.pages() {
            page.pulse();
        }
    }

    fn show_event(&self, event: Event) {
        if !self.updating_apps() || self.closed() {
            return;
        }
        match event {
            Event::Preparing => self.0.batch.borrow_mut().phase = Some(Phase::Preparing),
            Event::Building(_) => self.0.batch.borrow_mut().phase = Some(Phase::Building),
            Event::Installing => self.0.batch.borrow_mut().phase = Some(Phase::Installing),
            Event::Waiting(app) => {
                self.set_stage(&app, AppStage::Waiting);
            }
            Event::Checking(app) => {
                self.set_stage(&app, AppStage::Checking);
            }
            Event::Downloaded(app) => {
                self.set_stage(&app, AppStage::Downloaded);
            }
            Event::Downloading(Some(app), progress) => {
                if self.set_stage(&app, AppStage::Downloading)
                    && let Some(row) = self.0.list.row(&app)
                {
                    let total = progress.total.filter(|total| *total > 0);
                    row.show_progress(&Shown {
                        text: &progress.describe(),
                        fraction: total.map(|total| progress.done as f64 / total as f64),
                        downloading: progress.state != Transfer::Waiting,
                        paused: progress.state == Transfer::Paused,
                        stoppable: true,
                    });
                }
            }
            // Alone, it is the result.
            Event::Failed(app, error) => {
                if self.leave_batch(&app) && !self.0.batch.borrow().active.is_empty() {
                    self.toast(&error);
                }
            }
            Event::Cancelled(app) => {
                self.leave_batch(&app);
            }
            _ => (),
        }
    }

    /// False for one that does not take part, or not for long.
    fn set_stage(&self, app: &App, now: AppStage) -> bool {
        match self.0.batch.borrow_mut().stage_mut(app) {
            Some(stage) if *stage != AppStage::Cancelling => {
                *stage = now;
                true
            }
            _ => false,
        }
    }

    fn leave_batch(&self, app: &App) -> bool {
        let known = {
            let mut batch = self.0.batch.borrow_mut();
            let before = batch.active.len();
            batch.active.retain(|(other, _)| **other != *app);
            batch.active.len() < before
        };
        if known && let Some(row) = self.0.list.row(app) {
            row.hide_progress();
        }
        known
    }

    pub(super) fn cancel_batch(&self) {
        self.drop_queue();
        for (_, stage) in &mut self.0.batch.borrow_mut().active {
            *stage = AppStage::Cancelling;
        }
        self.pulse();
    }

    pub(super) fn drop_queue(&self) {
        let queue = std::mem::take(&mut self.0.batch.borrow_mut().queue);
        for row in queue.iter().filter_map(|app| self.0.list.row(app)) {
            row.hide_progress();
        }
    }

    pub fn cancel_app(&self, app: &Arc<App>) {
        let queued = {
            let queue = &mut self.0.batch.borrow_mut().queue;
            let before = queue.len();
            queue.retain(|other| other != app);
            queue.len() < before
        };
        if queued {
            if let Some(row) = self.0.list.row(app) {
                row.hide_progress();
            }
        } else if self.0.batch.borrow().holds(app)
            && let Some(updater) = self.updater()
        {
            if updater.cancel_app(app) {
                self.set_stage(app, AppStage::Cancelling);
                // The last one takes the whole update with it.
                if updater.control.stopped() {
                    self.drop_question();
                }
                self.pulse();
            } else {
                self.toast("Too late to cancel, it is being installed.");
            }
        }
    }

    fn end_batch(&self) {
        let active = {
            let mut batch = self.0.batch.borrow_mut();
            batch.running = false;
            batch.phase = None;
            std::mem::take(&mut batch.active)
        };
        for row in active.iter().filter_map(|(app, _)| self.0.list.row(app)) {
            row.hide_progress();
        }
        self.sync_busy();
    }

    fn show_updated(&self, result: Result<UpdatePlan>) {
        self.end_batch();
        match result {
            Err(Error::Cancelled) => {
                self.toast("Cancelled. Partial downloads continue next time.");
                self.start_queue();
                return;
            }
            Err(error) => self.show_error(&error, "Update failed"),
            Ok(plan) => {
                let again = match plan.updates.len() {
                    _ if plan.next_boot => "Restart",
                    1 => "Reopen it",
                    _ => "Reopen them",
                };
                let names = updated_names(&plan);
                self.toast(&format!("{names} updated. {again} to use the new version."));
            }
        }
        self.recall(); // the new versions, without waiting for the check
        self.check(); // then goes on with the queue
    }

    pub(super) fn start_queue(&self) {
        let mut queue = std::mem::take(&mut self.0.batch.borrow_mut().queue);
        queue.retain(|app| {
            let row = self.0.list.row(app);
            if let Some(row) = &row {
                row.hide_progress();
            }
            row.is_some_and(|row| row.status().outdated())
        });
        self.start(queue);
    }
}
