//! The System page: the full NixOS update.

mod board;
mod card;
mod github;
mod head;
mod questions;
mod run;
mod steps;

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::changes::system::github as remote;
use crate::changes::system::status;
use crate::config::SETTINGS;
use crate::structures::{CacheState, GithubStatus, SystemStatus, describe_status};
use crate::ui::pages::Page;
use crate::ui::pages::parts::column;
use crate::ui::pages::system::card::UpdateCard;
use crate::ui::pages::system::github::GitHubCard;
use crate::ui::pages::system::run::Run;
use crate::ui::{Window, clear, hero, page_box, paragraph, run_in_background, scrolled};
use crate::utils::{Result, format_time};

/// What the top of the page was built from.
#[derive(Clone, PartialEq)]
struct Content {
    status: Result<SystemStatus>,
    github: Option<GithubStatus>,
    /// Why GitHub could not be asked.
    offline: String,
    /// Has the time a build takes in it.
    described: Option<(&'static str, String)>,
}

#[derive(Clone)]
pub struct SystemPage(Rc<Inner>);

struct Inner {
    window: Window,
    root: gtk::Overlay,
    /// Everything above the running update.
    top: gtk::Box,
    card: UpdateCard,
    note: gtk::Label,
    status: RefCell<Option<SystemStatus>>,
    github: RefCell<Option<GithubStatus>>,
    offline: RefCell<String>,
    loading: Cell<bool>,
    /// While GitHub builds, it is asked again and again.
    polling: Cell<bool>,
    shown: RefCell<Option<Content>>,
    shown_card: RefCell<Option<GitHubCard>>,
    /// Those that start an update.
    buttons: RefCell<Vec<gtk::Button>>,
    /// The update that runs.
    run: RefCell<Option<Run>>,
}

/// What is installed, and what GitHub offers.
fn fetch_status(repo: &Path, found: Option<&GithubStatus>) -> SystemStatus {
    let wanted = found.and_then(|found| found.ready.as_deref().or(found.tip.as_deref()));
    status::fetch(repo, wanted)
}

impl SystemPage {
    pub fn new(window: &Window) -> Self {
        let (top, card) = (column(18), UpdateCard::new(window));
        let note = paragraph("", &["dim-label"]);
        note.set_margin_start(4);
        note.set_margin_end(4);
        let content = page_box();
        content.append(&top);
        content.append(&card.root);
        content.append(&note);
        let port = scrolled(&content);
        port.set_hexpand(true);
        let root = gtk::Overlay::builder().child(&port).build();
        root.add_overlay(card.board.tip());
        Self(Rc::new(Inner {
            window: window.clone(),
            root,
            top,
            card,
            note,
            status: RefCell::default(),
            github: RefCell::default(),
            offline: RefCell::default(),
            loading: Cell::default(),
            polling: Cell::default(),
            shown: RefCell::default(),
            shown_card: RefCell::default(),
            buttons: RefCell::default(),
            run: RefCell::default(),
        }))
    }

    /// As it was last read.
    pub fn status(&self) -> Option<SystemStatus> {
        self.0.status.borrow().clone()
    }

    fn is_running(&self) -> bool {
        self.0.run.borrow().is_some()
    }

    /// The last answer is there at once, and is all there is offline.
    fn recall(&self) {
        let (repo, state) = (
            self.0.window.repo().to_owned(),
            self.0.window.state().to_owned(),
        );
        let first = self.status().is_none();
        let page = self.clone();
        run_in_background(
            move || {
                let found = remote::load(&state, &repo, status::prefetched().as_deref());
                let known = found.as_ref().map(|(found, _)| found);
                let status = first.then(|| fetch_status(&repo, known));
                Ok((status, found))
            },
            move |result| {
                let (status, found) = result.unwrap_or_default();
                if let Some(status) = status {
                    page.0
                        .github
                        .replace(found.as_ref().map(|(found, _)| found.clone()));
                    if !page.is_running() {
                        page.show(Ok(status));
                    }
                }
                page.ask_github(found);
            },
        );
    }

    fn ask_github(&self, known: Option<(GithubStatus, f64)>) {
        let (repo, state) = (
            self.0.window.repo().to_owned(),
            self.0.window.state().to_owned(),
        );
        let page = self.clone();
        run_in_background(
            move || {
                let mut offline = String::new();
                let found = match remote::fetch(&state, &repo, status::prefetched().as_deref()) {
                    Ok(found) => Some(found),
                    Err(error) => {
                        offline = error.to_string().trim_end_matches('.').into();
                        known.map(|(found, when)| {
                            let when = format_time(when, "%d %B, %H:%M");
                            offline += &format!(". This is from {when}");
                            found
                        })
                    }
                };
                Ok((fetch_status(&repo, found.as_ref()), found, offline))
            },
            move |result| match result {
                Ok((status, found, offline)) => page.finish(Ok(status), found, offline),
                Err(error) => page.finish(Err(error), None, String::new()),
            },
        );
    }

    fn finish(&self, status: Result<SystemStatus>, found: Option<GithubStatus>, offline: String) {
        let inner = &self.0;
        let before = inner.github.replace(found.clone());
        inner.offline.replace(offline);
        inner.loading.set(false);
        let building =
            |found: &GithubStatus| found.cache == CacheState::Building && found.tip.is_some();
        if let (Some(found), Some(before)) = (&found, &before)
            && found.cache == CacheState::Ready
            && building(before)
            && before.tip == found.tip
        {
            inner
                .window
                .toast("GitHub finished the newest version. It is ready to download.");
        }
        if !self.is_running() {
            self.show(status);
        }
        if found.as_ref().is_some_and(building) && !inner.polling.replace(true) {
            self.watch();
        }
    }

    /// While GitHub builds, look at the cache every minute (it has no hourly
    /// limit) and at GitHub every ten.
    fn watch(&self) {
        let (page, polls) = (self.clone(), Cell::new(0_u32));
        glib::timeout_add_seconds_local(60, move || {
            let wanted = match page.0.github.borrow().as_ref() {
                Some(found) if found.cache == CacheState::Building => found.digest.clone(),
                _ => {
                    page.0.polling.set(false);
                    return glib::ControlFlow::Break;
                }
            };
            polls.set(polls.get() + 1);
            let whole = polls.get().is_multiple_of(10);
            let page = page.clone();
            run_in_background(
                move || Ok(whole || remote::fetch_published() == Some(wanted)),
                move |news| {
                    if news == Ok(true) {
                        page.refresh();
                    }
                },
            );
            glib::ControlFlow::Continue
        });
    }

    fn show(&self, status: Result<SystemStatus>) {
        let inner = &self.0;
        let github = inner.github.borrow().clone();
        // Rebuilding would close what is open, so only when something changed.
        let content = Content {
            described: github.as_ref().map(describe_status),
            status,
            github,
            offline: inner.offline.borrow().clone(),
        };
        if content.github.is_some() && inner.shown.borrow().as_ref() == Some(&content) {
            return;
        }
        inner.shown.replace(Some(content.clone()));
        let opened = inner.shown_card.take().map(|card| card.opened());
        inner.buttons.take();
        clear(&inner.top);
        let status = match content.status {
            Ok(status) => status,
            Err(error) => {
                inner.top.append(&hero(
                    "Could not read the system state",
                    &error.to_string(),
                    &[],
                ));
                return;
            }
        };
        inner.status.replace(Some(status.clone()));

        self.show_head(&status, content.github.as_ref());
        if let Some(github) = &content.github {
            let card = GitHubCard::new(&inner.window, github, opened.unwrap_or_default());
            if !card.is_empty() {
                inner.top.append(&card.root);
            }
            inner.shown_card.replace(Some(card));
            self.offer_newest(&status, github);
        }
        let remark = if !content.offline.is_empty() {
            format!("GitHub could not be checked: {}.", content.offline)
        } else if inner.loading.get() && content.github.is_none() {
            "Checking GitHub…".into()
        } else {
            String::new()
        };
        if !remark.is_empty() {
            let remark = paragraph(&remark, &["dim-label"]);
            remark.set_margin_start(4);
            inner.top.append(&remark);
        }
        if status.restart {
            inner.top.append(&self.restart_row());
        }
        self.set_busy(inner.window.busy());
        inner.window.security_news();
    }
}

impl Page for SystemPage {
    fn widget(&self) -> gtk::Widget {
        self.0.root.clone().upcast()
    }

    fn refresh(&self) {
        if self.0.loading.replace(true) {
            return;
        }
        if SETTINGS.system.is_some() {
            self.recall();
            return;
        }
        // Only what the Security page shows.
        let (page, repo) = (self.clone(), self.0.window.repo().to_owned());
        run_in_background(
            move || Ok(fetch_status(&repo, None)),
            move |status| page.finish(status, None, String::new()),
        );
    }

    /// Read at the start, and then only when asked.
    fn open(&self) {}

    fn set_busy(&self, busy: bool) {
        for button in self.0.buttons.borrow().iter() {
            button.set_sensitive(!busy);
        }
    }

    fn pulse(&self) {
        self.follow_run();
    }

    fn cancelling(&self) {
        self.0.card.say("Cancelling…");
    }
}
