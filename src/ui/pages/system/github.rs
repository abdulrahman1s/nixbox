use adw::prelude::*;

use crate::structures::{CacheState, GithubStatus, describe_status};
use crate::ui::Window;
use crate::ui::dialogs::{new_fact, new_list};
use crate::ui::pages::parts::web_button;
use crate::utils::{first_chars, plural};

/// Which of its rows are open: the commits, the changes.
pub type Opened = [bool; 2];

/// New commits, whether CI built them, and what they move.
pub struct GitHubCard {
    pub root: gtk::ListBox,
    lists: [Option<adw::ExpanderRow>; 2],
}

/// Icon and colour. No spinner: it would redraw for hours.
fn mark(state: CacheState) -> gtk::Image {
    let (icon, class) = match state {
        CacheState::Ready => ("object-select-symbolic", "success"),
        CacheState::Failed => ("dialog-error-symbolic", "error"),
        CacheState::Uncached => ("software-update-available-symbolic", "accent"),
        CacheState::Waiting => ("content-loading-symbolic", "dim-label"),
        CacheState::Building => ("view-refresh-symbolic", "accent"),
    };
    image(icon, class)
}

fn image(icon: &str, class: &str) -> gtk::Image {
    gtk::Image::builder()
        .icon_name(icon)
        .css_classes([class])
        .build()
}

/// A row that opens to a list of titles and texts.
fn list_row(title: &str, entries: impl Iterator<Item = (String, String)>) -> adw::ExpanderRow {
    let row = adw::ExpanderRow::builder()
        .use_markup(false)
        .title(title)
        .build();
    for (name, text) in entries {
        let entry = new_fact(&name, &text);
        entry.set_title_lines(1);
        row.add_row(&entry);
    }
    row
}

impl GitHubCard {
    pub fn new(window: &Window, state: &GithubStatus, opened: Opened) -> Self {
        let root = new_list();
        let mut lists = [None, None];
        if state.tip.is_some() {
            let (title, text) = describe_status(state);
            let row = new_fact(title, &text);
            row.add_prefix(&mark(state.cache));
            if !state.run.is_empty() {
                row.add_suffix(&web_button(window, &state.run, "Open"));
            }
            root.append(&row);

            let count = state.commits.len();
            let commits = state.commits.iter().take(40).map(|commit| {
                let about = format!("{} · {}", first_chars(&commit.sha, 7), commit.date);
                (commit.title.clone(), about)
            });
            let title = format!("{count} new commit{}", plural(count));
            lists[0] = Some(list_row(&title, commits));
            if !state.changes.is_empty() {
                let title = if state.ready.is_some() {
                    "What Update System brings"
                } else {
                    "What the newest version brings"
                };
                let changes = state.changes.iter().map(|change| {
                    (
                        change.name.clone(),
                        format!("{} → {}", change.old, change.new),
                    )
                });
                lists[1] = Some(list_row(title, changes));
            }
            for (row, open) in lists.iter().zip(opened) {
                if let Some(row) = row {
                    root.append(row);
                    row.set_expanded(open);
                }
            }
        }
        if state.failures > 0 {
            let times = match state.failures {
                1 => "last night".into(),
                times => format!("{times} times in a row"),
            };
            let row = new_fact(
                &format!("GitHub's nightly update failed {times}"),
                "No newer versions arrive until it works again.",
            );
            row.add_prefix(&image("dialog-warning-symbolic", "warning"));
            row.add_suffix(&web_button(window, &state.failure, "See why"));
            root.append(&row);
        }
        if state.unpushed {
            let row = new_fact(
                "Your configuration has commits that are not on GitHub",
                "Push or rebase them before the next system update.",
            );
            row.add_prefix(&image("dialog-warning-symbolic", "warning"));
            root.append(&row);
        }
        Self { root, lists }
    }

    pub fn is_empty(&self) -> bool {
        self.root.first_child().is_none()
    }

    pub fn opened(&self) -> Opened {
        let open =
            |row: &Option<adw::ExpanderRow>| row.as_ref().is_some_and(ExpanderRowExt::is_expanded);
        [open(&self.lists[0]), open(&self.lists[1])]
    }
}
