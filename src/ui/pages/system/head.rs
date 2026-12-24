use std::process::Command;
use std::rc::Rc;

use gtk::prelude::*;

use crate::structures::{CacheState, GithubStatus, Proposal, SystemStatus};
use crate::ui::pages::system::SystemPage;
use crate::ui::{Window, hero, paragraph, text_button};
use crate::utils::format_age;

const NOTE: &str = "Apps on the Apps page keep their versions; update them there. \
Your configuration stays on the current versions until the update is installed. \
You can pause or cancel before that, or rebuild meanwhile. With the window closed it goes on in the background.";

impl SystemPage {
    pub(super) fn show_head(&self, status: &SystemStatus, github: Option<&GithubStatus>) {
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
    pub(super) fn offer_newest(&self, status: &SystemStatus, github: &GithubStatus) {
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

    pub(super) fn restart_row(&self) -> gtk::Box {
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
