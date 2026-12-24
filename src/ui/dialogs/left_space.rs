use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;

use crate::nix::cleanup::{CleanupJob, clean, find_holders};
use crate::structures::{CleanupItem, Proposal, StorePaths};
use crate::ui::dialogs::{ChangeDialog, weakly};
use crate::ui::{ProgressRow, Shown, clear, label, paragraph, run_in_background, text_button};
use crate::utils::{Error, Result, human_size_or, plural};

/// The space that a removed app still takes, and a way to free it.
#[derive(Clone)]
pub struct LeftSpace {
    pub root: gtk::Box,
    base: Rc<ChangeDialog>,
}

fn size_of(item: &CleanupItem) -> String {
    human_size_or(item.size.unwrap_or(0), "0 MB")
}

fn build_question(item: &CleanupItem) -> Proposal {
    let count = item.versions.len();
    let (many, one) = (plural(count), if count == 1 { "s" } else { "" });
    let versions = if count > 0 {
        format!(
            "This deletes the {count} older system version{many} that still contain{one} it, so you can no longer go back to them or undo the removal. "
        )
    } else {
        String::new()
    };
    Proposal {
        heading: "Free the space now?".into(),
        text: format!("{versions}It also deletes every other unused Nix package."),
        action: "Free Space".into(),
        details: Default::default(),
    }
}

fn describe_holders(item: &CleanupItem) -> String {
    let count = item.versions.len();
    let holders = if count > 0 {
        format!("kept by {count} older system version{}.", plural(count))
    } else {
        "but nothing uses it any more.".into()
    };
    format!("{} is still on the disk, {holders}", size_of(item))
}

impl LeftSpace {
    pub fn new(base: &Rc<ChangeDialog>, paths: StorePaths) -> Self {
        let this = Self {
            root: gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(8)
                .build(),
            base: base.clone(),
        };
        this.root
            .append(&paragraph("Checking its space…", &["dim-label"]));
        let shown = this.clone();
        run_in_background(
            move || Ok(find_holders(&paths)),
            move |found| {
                clear(&shown.root);
                if let Ok((item, running)) = found {
                    shown.show(item, running);
                }
            },
        );
        this
    }

    fn append(&self, text: &str) {
        let text = paragraph(text, &["dim-label"]);
        text.set_margin_start(4);
        self.root.append(&text);
    }

    /// `running`: the system that runs now still contains it.
    fn show(&self, item: CleanupItem, running: bool) {
        let heading = label("Its space", &["heading"]);
        heading.set_margin_start(4);
        self.root.append(&heading);
        let size = size_of(&item);
        if running {
            return self.append(&format!("The system you started today still contains it. Restart the computer, then clean “Removed apps” on the Clean Up page to get {size} back."));
        }
        self.append(&describe_holders(&item));
        let root = self.root.downgrade();
        let free = text_button(
            &format!("Free {size}…"),
            &[],
            weakly(&Rc::downgrade(&self.base), move |base| {
                let Some(root) = root.upgrade() else { return };
                let (this, item) = (
                    Self {
                        root,
                        base: base.clone(),
                    },
                    item.clone(),
                );
                base.window
                    .dialog(&build_question(&item), true, move |yes| {
                        if yes {
                            this.clean(item.clone());
                        }
                    });
            }),
        );
        free.set_halign(gtk::Align::Start);
        self.root.append(&free);
    }

    fn clean(&self, item: CleanupItem) {
        let window = &self.base.window;
        if window.busy() {
            window.toast("Wait until the current task is finished.");
            return;
        }
        window.set_cleaning(true);
        self.base.dialog.set_can_close(false);
        self.base.set_buttons(&[]);
        clear(&self.root);
        let job = Arc::new(CleanupJob::new(0));
        let stopped = job.clone();
        let progress = ProgressRow::new(|| (), move || stopped.stop());
        self.root.append(&progress.root);

        let shown = job.clone();
        let show = move || {
            let now = shown.describe();
            progress.show(&Shown {
                stoppable: now.stoppable,
                ..Shown::new(&now.text, now.fraction)
            });
        };
        show();
        let timer = glib::timeout_add_local(Duration::from_millis(200), move || {
            show();
            glib::ControlFlow::Continue
        });
        let this = self.clone();
        run_in_background(
            move || clean(&item, &job).map_err(Error::new),
            move |result| {
                timer.remove();
                this.show_result(&result);
            },
        );
    }

    fn show_result(&self, result: &Result<Option<u64>>) {
        self.base.window.set_cleaning(false);
        self.base.window.reload_page("clean");
        self.base.dialog.set_can_close(true);
        self.base.show_done();
        clear(&self.root);
        self.append(&match result {
            Err(error) => format!("The space could not be freed: {error}"),
            Ok(None) => "Nothing was cleaned. You can do it later on the Clean Up page.".into(),
            Ok(Some(size)) => format!("{} freed.", human_size_or(*size, "Nothing")),
        });
    }
}
