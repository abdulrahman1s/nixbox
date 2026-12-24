//! The Security page: known flaws in what is installed, and what fixes them.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::glib;

use crate::config::paths;
use crate::nix::security;
use crate::structures::{App, Finding, SecurityReport};
use crate::ui::dialogs::new_fact;
use crate::ui::pages::Page;
use crate::ui::pages::parts::{listing, section, web_button};
use crate::ui::{
    Window, clear, hero, label, page_box, paragraph, run_in_background, scrolled, text_button,
};
use crate::utils::{Error, Result, format_time, join_some, now, plural};

const BROWSERS: [&str; 1] = ["brave-origin"];

/// Days after which the system packages are old.
const OLD: i64 = 30;

/// Seconds after which an answer is asked for again.
const DAY: f64 = 86400.0;

/// Flaws per package.
const SHOWN: usize = 8;

#[derive(Clone)]
enum Remedy {
    UpdateApp(Arc<App>),
    ShowSystem,
    /// It comes by itself.
    Wait,
}

/// Something to do that needs no flaw database.
#[derive(Clone)]
struct Advice {
    title: String,
    text: String,
    remedy: Remedy,
}

#[derive(Clone)]
pub struct SecurityPage(Rc<Inner>);

struct Inner {
    window: Window,
    root: gtk::ScrolledWindow,
    content: gtk::Box,
    report: RefCell<Option<Rc<SecurityReport>>>,
    /// Of the last check.
    error: RefCell<Option<Error>>,
    checking: Cell<bool>,
    loaded: Cell<bool>,
    buttons: RefCell<Vec<gtk::Button>>,
}

/// Whole days since a date such as 2026-12-01.
fn days_since(date: &str) -> Option<i64> {
    let mut parts = date.split('-').map(|part| part.parse().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    let days = |year, month, day| {
        let date = glib::DateTime::from_utc(year, month, day, 0, 0, 0.0).ok()?;
        Some(date.to_unix() / 86400)
    };
    let (this_year, this_month, today) = glib::DateTime::now_local().ok()?.ymd();
    Some(days(this_year, this_month, today)? - days(year, month, day)?)
}

impl SecurityPage {
    pub fn new(window: &Window) -> Self {
        let content = page_box();
        let root = scrolled(&content);
        root.set_hexpand(true);
        Self(Rc::new(Inner {
            window: window.clone(),
            root,
            content,
            report: RefCell::new(security::load(&paths::state_path()).map(Rc::new)),
            error: RefCell::default(),
            checking: Cell::default(),
            loaded: Cell::default(),
            buttons: RefCell::default(),
        }))
    }

    fn report(&self) -> Option<Rc<SecurityReport>> {
        self.0.report.borrow().clone()
    }

    fn advice(&self) -> Vec<Advice> {
        let window = &self.0.window;
        let mut found: Vec<Advice> = window
            .statuses()
            .into_iter()
            .filter(|status| BROWSERS.contains(&status.app.id.as_str()) && status.outdated())
            .map(|status| Advice {
                title: format!("Update {}", status.app.name),
                text: format!(
                    "{} → {}. Browser releases nearly always fix security problems.",
                    status.installed,
                    status.latest.unwrap_or_default()
                ),
                remedy: Remedy::UpdateApp(status.app),
            })
            .collect();
        if let Some(system) = window.system_status()
            && let Some(age) = days_since(&system.installed_date).filter(|age| *age > OLD)
        {
            let (text, remedy) = if system.rev.is_some() {
                (
                    "Fixes from the time since then are missing.",
                    Remedy::ShowSystem,
                )
            } else {
                (
                    "No update is prepared yet; it comes in the background.",
                    Remedy::Wait,
                )
            };
            found.push(Advice {
                title: format!("System packages are {age} days old"),
                text: text.into(),
                remedy,
            });
        }
        found
    }

    fn finish(&self, result: Result<SecurityReport>) {
        self.0.checking.set(false);
        match result {
            Ok(report) => {
                self.0.report.replace(Some(Rc::new(report)));
            }
            Err(error) => {
                self.0.error.replace(Some(error));
            }
        }
        // Also shows the report.
        self.0.window.security_news();
    }

    fn show_report(&self) {
        let inner = &self.0;
        let (advice, report) = (self.advice(), self.report());
        clear(&inner.content);
        inner.buttons.take();
        inner.content.append(&self.head(report.as_deref()));
        if !advice.is_empty() {
            let rows = listing(advice.into_iter().map(|advice| self.advice_row(advice)));
            inner.content.append(&section("Do this first", &rows, None));
        }
        if let Some(report) = report {
            let rows = |fixed: bool| {
                let found = report.findings.iter();
                let found = found.filter(|found| found.fixed.is_some() == fixed);
                let rows: Vec<adw::ExpanderRow> =
                    found.map(|found| self.finding_row(found)).collect();
                (!rows.is_empty()).then(|| listing(rows))
            };
            if let Some(fixable) = rows(true) {
                let window = inner.window.clone();
                let button = text_button("Show Update", &["flat"], move || {
                    window.show_page("system");
                });
                inner.content.append(&section(
                    "Fixed by the system update",
                    &fixable,
                    Some(&button),
                ));
            }
            if let Some(waiting) = rows(false) {
                inner
                    .content
                    .append(&section("No fix ready yet", &waiting, None));
            }
            let note = paragraph(
                "Lists flaws known to be used in attacks, and critical ones from the past year, from the US vulnerability database. \
                 Packages are matched by name and version, so one that Nix already patched can still show up here, and a flaw can be missed.",
                &["dim-label"],
            );
            note.set_margin_start(4);
            note.set_margin_end(4);
            inner.content.append(&note);
        }
        self.set_busy(inner.window.busy());
    }

    fn head(&self, report: Option<&SecurityReport>) -> gtk::Box {
        let (checking, error) = (self.0.checking.get(), self.0.error.borrow());
        let Some(report) = report else {
            let Some(error) = error.as_ref().filter(|_| !checking) else {
                return hero(
                    "Checking for known flaws…",
                    "This downloads about 3 MB",
                    &[],
                );
            };
            let page = self.clone();
            return hero(
                "Could not check for known flaws",
                &error.to_string(),
                &[&text_button("Try Again", &["pill"], move || page.refresh())],
            );
        };
        let count = report.findings.len();
        let attacked = report.findings.iter().filter(|found| found.attacked());
        let title = match (attacked.count(), count) {
            (0, 0) => "No urgent flaws found".into(),
            (0, count) => format!("{count} package{} with a critical flaw", plural(count)),
            (attacked, _) => format!("{attacked} package{} to update soon", plural(attacked)),
        };
        let when = format!("Checked {}", format_time(report.checked, "%d %B, %H:%M"));
        let about = match error.as_ref() {
            _ if checking => "Checking again…".into(),
            Some(error) => format!("The new check failed: {error} · {when}"),
            None => when,
        };
        hero(&title, &about, &[])
    }

    fn advice_row(&self, advice: Advice) -> adw::ActionRow {
        let row = new_fact(&advice.title, &advice.text);
        let window = self.0.window.clone();
        let classes = ["suggested-action"];
        let button = match advice.remedy {
            Remedy::Wait => return row,
            Remedy::ShowSystem => text_button("Show Update", &classes, move || {
                window.show_page("system");
            }),
            Remedy::UpdateApp(app) => text_button("Update", &classes, move || {
                window.show_page("apps");
                window.start(vec![app.clone()]);
            }),
        };
        row.add_suffix(&button);
        self.0.buttons.borrow_mut().push(button);
        row
    }

    fn finding_row(&self, found: &Finding) -> adw::ExpanderRow {
        let version = match &found.fixed {
            Some(fixed) => format!("{} → {fixed}", found.version),
            None => found.version.clone(),
        };
        let users = if found.used_by.is_empty() {
            "Used by NixOS itself".into()
        } else {
            format!("Used by {}", join_some(&found.used_by, 4))
        };
        let row = adw::ExpanderRow::builder()
            .use_markup(false)
            .title(format!("{} {version}", found.package))
            .subtitle(users)
            .build();
        let badge = if found.attacked() {
            label("Used in attacks", &["badge", "badge-attacked"])
        } else {
            let worst = found.flaws.first().map_or(0.0, |flaw| flaw.score);
            label(&format!("Critical {worst}"), &["badge", "badge-critical"])
        };
        badge.set_valign(gtk::Align::Center);
        row.add_suffix(&badge);
        for flaw in found.flaws.iter().take(SHOWN) {
            let line = new_fact(&format!("{} · {}", flaw.id, flaw.score), &flaw.summary);
            line.set_subtitle_lines(4);
            line.add_suffix(&web_button(&self.0.window, &flaw.link(), "Details"));
            row.add_row(&line);
        }
        if found.flaws.len() > SHOWN {
            let more = found.flaws.len() - SHOWN;
            row.add_row(&new_fact(&format!("{more} more"), ""));
        }
        row
    }
}

impl Page for SecurityPage {
    fn widget(&self) -> gtk::Widget {
        self.0.root.clone().upcast()
    }

    fn loaded(&self) -> bool {
        self.0.loaded.get()
    }

    /// Checks when the last answer is older than a day.
    fn open(&self) {
        if self.0.loaded.replace(true) {
            return;
        }
        let report = self.report();
        if report.is_some_and(|report| now() - report.checked < DAY) {
            self.show_report();
        } else {
            self.refresh();
        }
    }

    fn refresh(&self) {
        if self.0.checking.replace(true) {
            return;
        }
        self.0.loaded.set(true);
        self.0.error.take();
        self.show_report();
        let page = self.clone();
        run_in_background(
            || security::fetch(&paths::state_path()),
            move |result| page.finish(result),
        );
    }

    fn set_busy(&self, busy: bool) {
        for button in self.0.buttons.borrow().iter() {
            button.set_sensitive(!busy);
        }
    }

    fn updates_changed(&self) {
        if self.loaded() {
            self.show_report();
        }
    }

    fn needs_attention(&self) -> bool {
        let fixable = |found: &Finding| found.attacked() && found.fixed.is_some();
        self.report()
            .is_some_and(|report| report.findings.iter().any(fixable))
            || !self.advice().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn age_of_a_date() {
        let ago = |days: f64| days_since(&format_time(now() - days * DAY, "%Y-%m-%d"));
        assert_eq!(ago(0.0), Some(0));
        assert!((39..=41).contains(&ago(40.0).unwrap()));
        assert_eq!(days_since(""), None);
    }
}
