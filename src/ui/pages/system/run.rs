//! A system update that was started here.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use serde_json::Value;

use crate::changes::machine::RealMachine;
use crate::changes::system::update::SystemUpdate;
use crate::changes::updater::Updater;
use crate::nix::origins::Origins;
use crate::nix::root::PKEXEC;
use crate::nix::sizes::{self, SYSTEM};
use crate::structures::{
    DownloadEstimate, Event, PackageTask, Progress, Proposal, Step, SystemPlan, Transfer,
    overall_progress,
};
use crate::ui::pages::Page;
use crate::ui::pages::system::SystemPage;
use crate::ui::pages::system::card::Figure;
use crate::ui::pages::system::steps::Stage;
use crate::ui::{Shown, events_to, run_in_background};
use crate::utils::{Error, Result, cache, human_size, human_time, lock, plural};

/// Settings and small wrappers are always built here; this is more than those.
const MANY_BUILDS: usize = 400;

/// Name of the saved time that preparing took.
const PREPARE: &str = "prepare";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Preparing,
    Downloading,
    Importing,
    Building,
    Paused,
    Installing,
}

pub struct Run {
    phase: Phase,
    /// How many of how many packages.
    built: (u64, u64),
    step: (Step, f64, String),
    /// Seconds that preparing took the last time.
    usual: Option<u64>,
    /// When preparing or building began.
    since: Arc<Mutex<Instant>>,
    /// Whether the update waits for an answer.
    asking: Arc<AtomicBool>,
}

impl Run {
    fn new(usual: Option<u64>, since: Arc<Mutex<Instant>>, asking: Arc<AtomicBool>) -> Self {
        Self {
            phase: Phase::Preparing,
            built: (0, 0),
            step: (Step::Merge, 0.0, String::new()),
            usual,
            since,
            asking,
        }
    }

    fn lasted(&self) -> Duration {
        lock(&self.since).elapsed()
    }

    fn describe_preparing(&self) -> String {
        if self.step.0 == Step::Lookup {
            return "Finding out where to download each package…".into();
        }
        if self.asking.load(SeqCst) {
            return "Waiting for your answer".into();
        }
        let usual = self.usual.map_or(String::new(), |usual| {
            format!(" · {} last time", describe_duration(usual))
        });
        let time = describe_duration(self.lasted().as_secs());
        format!("Working out what changes for {time}{usual}")
    }
}

fn describe_duration(seconds: u64) -> String {
    if seconds >= 60 {
        format!("{} min {} s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds} s")
    }
}

fn describe_download(needed: DownloadEstimate, limit: u64) -> Proposal {
    let size = if needed.size > 0 {
        format!("{} to download", human_size(needed.size))
    } else {
        "Everything is already downloaded".into()
    };
    let builds = if needed.builds > 0 {
        format!(", {} packages and settings to build here", needed.builds)
    } else {
        String::new()
    };
    let mut text = vec![format!("{size}{builds}.")];
    if needed.builds >= MANY_BUILDS {
        text.push(
            "That many can take hours, because GitHub has not built this version yet. \
             If you wait until it has, your computer only downloads."
                .into(),
        );
    }
    if needed.size > 0 && limit > 0 {
        text.push(format!(
            "The download is limited to {}/s.",
            human_size(limit)
        ));
    }
    Proposal::new(
        "Start the system update?".into(),
        &text,
        if needed.size > 0 { "Download" } else { "Build" },
        ("", String::new()),
    )
}

fn describe_plan(plan: &SystemPlan) -> Proposal {
    let mut notes = Vec::new();
    if plan.next_boot {
        notes.push("The NVIDIA driver changes, so the update takes effect after a restart.".into());
    } else if plan.restart {
        notes.push("It includes a new kernel, so restart afterwards.".into());
    }
    let count = plan.changes.len();
    notes.push(format!("{count} package{} change.", plural(count)));
    Proposal::new(
        "Install the system update?".into(),
        &notes,
        "Install",
        ("Changes", plan.changes.join("\n")),
    )
}

impl SystemPage {
    pub(super) fn start(&self, rev: &str) {
        let window = &self.0.window;
        if window.busy() {
            return;
        }
        let (control, confirm) = (window.new_control(), window.confirm());
        let state = window.state().to_owned();
        let page = self.clone();
        let emit = events_to(move |event| page.on_event(event));
        let updater = Updater::new(
            window.repo().to_owned(),
            state.clone(),
            control.clone(),
            Arc::new(RealMachine),
            emit,
        );
        let updater = Arc::new(updater.privileged(&[PKEXEC]).whole());

        let since = Arc::new(Mutex::new(Instant::now()));
        let asking = Arc::new(AtomicBool::new(false));
        let usual = cache::load(&state, PREPARE, &Value::Null).map(|(seconds, _)| seconds);
        let run = Run::new(usual, since.clone(), asking.clone());

        let ask = confirm.clone();
        let agree = move |needed| {
            let seconds = lock(&since).elapsed().as_secs_f64().round() as u64;
            cache::save(&state, PREPARE, &seconds, &Value::Null);
            asking.store(true, SeqCst);
            let agreed = ask(&describe_download(needed, control.limit()));
            asking.store(false, SeqCst);
            agreed
        };
        let update = SystemUpdate::new(updater.clone(), Some(rev.into()), Box::new(agree));
        let task = move || update.run(&|plan| confirm(&describe_plan(plan)));
        let page = self.clone();
        if window.begin(updater, task, move |result| page.finish_run(result)) {
            self.0.run.replace(Some(run));
            self.0.card.start();
            self.follow_run();
        }
    }

    /// Show what no event tells: the time, and that something still goes on.
    pub(super) fn follow_run(&self) {
        let run = self.0.run.borrow();
        let Some(run) = run.as_ref() else {
            return;
        };
        let card = &self.0.card;
        card.follow();
        let (done, total) = run.built;
        let fraction = (total > 0).then(|| done as f64 / total as f64);
        match run.phase {
            Phase::Preparing => {
                let (step, fraction, detail) = &run.step;
                let text = run.describe_preparing();
                let fraction = overall_progress(*step, *fraction);
                card.show(Stage::Preparing, &Shown::new(&text, Some(fraction)), &[]);
                card.tasks.show(*step, detail);
            }
            // Its events come often enough.
            Phase::Downloading => (),
            Phase::Importing => {
                let now = Shown::new("Adding the files to Nix…", None);
                card.show(Stage::Downloading, &now, &[]);
            }
            Phase::Building => {
                let (text, figures) = if total > 0 {
                    ("", self.build_figures(run))
                } else {
                    ("Building…", Vec::new())
                };
                let now = Shown {
                    downloading: true,
                    ..Shown::new(text, fraction)
                };
                card.show(Stage::Building, &now, &figures);
            }
            Phase::Paused => {
                let now = Shown {
                    downloading: true,
                    paused: true,
                    ..Shown::new(
                        "Paused. Finished packages are kept.",
                        Some(fraction.unwrap_or(0.0)),
                    )
                };
                card.show(Stage::Building, &now, &[]);
            }
            Phase::Installing => {
                let now = Shown {
                    stoppable: false,
                    ..Shown::new("Installing… enter your password if asked", None)
                };
                card.show(Stage::Installing, &now, &[]);
            }
        }
    }

    fn build_figures(&self, run: &Run) -> Vec<Figure> {
        let (done, total) = run.built;
        let cores = Some(self.0.window.cores_used()).filter(|cores| !cores.is_empty());
        let time = human_time(run.lasted().as_secs_f64());
        vec![
            ("Built", done.to_string()),
            ("Remaining", total.saturating_sub(done).to_string()),
            ("Processor", cores.unwrap_or_else(|| "…".into())),
            ("Building for", time.trim_end_matches(" left").into()),
        ]
    }

    fn on_event(&self, event: Event) {
        let mut now = self.0.run.borrow_mut();
        let Some(run) = now.as_mut() else {
            return;
        };
        let card = &self.0.card;
        match event {
            Event::Board(items) => {
                self.explain(&items);
                card.set_items(items);
            }
            // The next `pulse` counts them.
            Event::Pieces(paths, fraction) => {
                for path in &paths {
                    card.board.update(path, fraction);
                }
            }
            Event::Step(step, fraction, text) => {
                if step == Step::Merge {
                    // Also when it starts again, because something was edited.
                    *lock(&run.since) = Instant::now();
                    run.built = (0, 0);
                }
                // Also the last word of a short step.
                card.tasks.show(step, &text);
                (run.phase, run.step) = (Phase::Preparing, (step, fraction, text));
            }
            Event::Downloading(None, progress) => {
                run.phase = Phase::Downloading;
                self.show_download(&progress);
            }
            Event::Importing => {
                run.phase = Phase::Importing;
                card.board.finish(Some(false));
                card.follow();
            }
            Event::Building(count) => {
                if run.phase != Phase::Building {
                    *lock(&run.since) = Instant::now();
                }
                run.phase = Phase::Building;
                if let Some(count) = count.filter(|(_, total)| *total > 0) {
                    run.built = count;
                }
            }
            Event::Paused => run.phase = Phase::Paused,
            Event::Installing => {
                run.phase = Phase::Installing;
                card.board.finish(None);
                card.follow();
            }
            _ => (),
        }
    }

    fn show_download(&self, progress: &Progress) {
        let total = progress.total.filter(|total| *total > 0);
        let now = Shown {
            downloading: true,
            paused: progress.state == Transfer::Paused,
            ..Shown::new(
                match progress.state {
                    Transfer::Paused => "Paused",
                    Transfer::Reconnecting => {
                        "Connection lost. It goes on by itself once the internet is back."
                    }
                    _ => "", // the figures tell the rest
                },
                total.map(|total| progress.done as f64 / total as f64),
            )
        };
        self.0
            .card
            .show(Stage::Downloading, &now, &progress.figures());
    }

    /// Find out which app each square belongs to. Without an answer they still
    /// tell their name and size.
    fn explain(&self, items: &[PackageTask]) {
        let needs: Vec<(String, Vec<String>)> = items
            .iter()
            .map(|item| (item.path.clone(), item.details.needs.clone()))
            .collect();
        let page = self.clone();
        run_in_background(
            move || {
                let (sizes, _) = sizes::fetch(Path::new(SYSTEM)).map_err(Error::new)?;
                let mut origins = Origins::new(Arc::new(sizes), &needs);
                let found: HashMap<_, _> = needs
                    .iter()
                    .map(|(path, _)| (path.clone(), origins.of(path)))
                    .collect();
                Ok(found)
            },
            move |found| match found {
                Ok(found) => page.0.card.board.explain(found),
                Err(error) => log::warn!("what the packages are for is unknown: {error}"),
            },
        );
    }

    fn finish_run(&self, result: Result<SystemPlan>) {
        self.0.run.take();
        self.0.card.root.set_visible(false);
        let window = &self.0.window;
        match result {
            Ok(plan) if plan.next_boot || plan.restart => {
                window.toast("System updated. Restart to finish.");
            }
            Ok(_) => window.toast("System updated."),
            Err(Error::Cancelled) => window.toast(
                "Cancelled. Your configuration was not changed, and the download continues next time.",
            ),
            Err(error) => window.show_error(&error, "Update failed"),
        }
        self.refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_asked_before_the_download() {
        let needed = |size, builds| DownloadEstimate { size, builds };
        let asked = describe_download(needed(2_000_000_000, 500), 1_000_000);
        assert_eq!(asked.action, "Download");
        assert!(asked.text.starts_with(
            "2.0 GB to download, 500 packages and settings to build here.\n\nThat many"
        ));
        assert!(asked.text.ends_with("limited to 1.0 MB/s."));
        let asked = describe_download(needed(0, 0), 1_000_000);
        assert_eq!(asked.action, "Build");
        assert_eq!(asked.text, "Everything is already downloaded.");
    }

    #[test]
    fn what_is_asked_before_installing() {
        let plan = SystemPlan {
            changes: vec!["x: 1 → 2".into()],
            restart: true,
            ..SystemPlan::default()
        };
        let asked = describe_plan(&plan);
        assert_eq!(
            asked.text,
            "It includes a new kernel, so restart afterwards.\n\n1 package change."
        );
        assert_eq!(asked.details, ("Changes".into(), "x: 1 → 2".into()));
    }
}
