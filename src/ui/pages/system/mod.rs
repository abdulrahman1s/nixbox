//! The System page: the full NixOS update.

mod board;
mod card;
mod github;
mod run;
mod steps;

use std::cell::{Cell, RefCell};
use std::process::Command;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::changes::system::github as remote;
use crate::changes::system::status;
use crate::config::SETTINGS;
use crate::structures::{CacheState, GithubStatus, Proposal, SystemStatus, describe_status};
use crate::ui::pages::Page;
use crate::ui::pages::parts::column;
use crate::ui::pages::system::card::UpdateCard;
use crate::ui::pages::system::github::GitHubCard;
use crate::ui::pages::system::run::Run;
use crate::ui::{
    Window, clear, hero, page_box, paragraph, run_in_background, scrolled, text_button,
};
use crate::utils::{Result, format_age, format_time};

const NOTE: &str = "Apps on the Apps page keep their versions; update them there. \
Your configuration stays on the current versions until the update is installed. \
You can pause or cancel before that, or rebuild meanwhile. With the window closed it goes on in the background.";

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
fn fetch_status(window_repo: &std::path::Path, found: Option<&GithubStatus>) -> SystemStatus {
    let wanted = found.and_then(|found| found.ready.as_deref().or(found.tip.as_deref()));
    status::fetch(window_repo, wanted)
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

    fn show_head(&self, status: &SystemStatus, github: Option<&GithubStatus>) {
        let inner = &self.0;
        let installed = format!(
            "Installed: NixOS {}, packages from {}",
            status.installed, status.installed_date
        );
        let Some(rev) = &status.rev else {
            inner
                .top
                .append(&hero("The system is up to date", &installed, &[]));
            inner.note.set_label("");
            return;
        };
        let compile_here = github.is_some_and(|found| {
            found.tip.as_ref() == Some(rev)
                && !matches!(found.cache, CacheState::Ready | CacheState::Uncached)
        });
        let (title, action, classes): (_, _, &[&str]) = if compile_here {
            ("New version on GitHub", "Update Anyway", &["pill"])
        } else {
            (
                "System update ready",
                "Update System",
                &["pill", "suggested-action"],
            )
        };
        let button = self.start_button(action, classes, rev);
        let when = if status.since > 0.0 {
            format!("Prepared {}", format_age(status.since))
        } else {
            "New on GitHub".into()
        };
        inner
            .top
            .append(&hero(title, &format!("{when} · {installed}"), &[&button]));
        if !status.summary.is_empty() {
            let summary = paragraph(&status.summary, &[]);
            summary.set_margin_start(4);
            inner.top.append(&summary);
        }
        inner.note.set_label(NOTE);
    }

    fn start_button(&self, text: &str, classes: &[&str], rev: &str) -> gtk::Button {
        let (page, rev) = (Rc::downgrade(&self.0), rev.to_owned());
        let button = text_button(text, classes, move || {
            if let Some(page) = page.upgrade() {
                Self(page).start(&rev);
            }
        });
        self.0.buttons.borrow_mut().push(button.clone());
        button
    }

    /// The large button installs what is ready; the newest is one click away.
    fn offer_newest(&self, status: &SystemStatus, github: &GithubStatus) {
        let (Some(rev), Some(tip)) = (&status.rev, &github.tip) else {
            return;
        };
        if rev == tip {
            return;
        }
        let text = paragraph(
            "Update System installs the newest version that is already built. \
             The one after it would have to be partly compiled here.",
            &["dim-label"],
        );
        text.set_hexpand(true);
        text.set_margin_start(4);
        let row = gtk::Box::builder().spacing(12).build();
        row.append(&text);
        row.append(&self.start_button("Use Newest", &["flat"], tip));
        self.0
            .card
            .root
            .bind_property("visible", &row, "visible")
            .sync_create()
            .invert_boolean()
            .build();
        self.0.top.append(&row);
    }

    fn restart_row(&self) -> gtk::Box {
        let text = paragraph("Restart to finish the last update.", &[]);
        text.set_hexpand(true);
        text.set_margin_top(14);
        text.set_margin_bottom(14);
        text.set_margin_start(16);
        let window = self.0.window.clone();
        let button = text_button("Restart…", &[], move || ask_to_restart(&window));
        button.set_margin_end(12);
        let row = gtk::Box::builder()
            .spacing(12)
            .css_classes(["card"])
            .build();
        row.append(&text);
        row.append(&button);
        row
    }
}

fn ask_to_restart(window: &Window) {
    let question = Proposal::new(
        "Restart now?".into(),
        &["Save your work first; open apps are closed.".into()],
        "Restart",
        ("", String::new()),
    );
    let to = window.clone();
    window.dialog(&question, true, move |yes| {
        if yes && let Err(error) = Command::new("systemctl").arg("reboot").spawn() {
            to.toast(&format!("The computer could not be restarted: {error}"));
        }
    });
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
