//! The Generations page: every installed system version, and deleting some.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::glib::{self, clone};
use gtk::pango;

use crate::changes::history;
use crate::config::paths;
use crate::nix::cleanup::{self, KEEP_GENERATIONS};
use crate::nix::generations::{self, SystemPaths, Usage};
use crate::structures::{CleanupItem, CleanupKind, Generation, Proposal, format_ranges};
use crate::ui::dialogs::new_fact;
use crate::ui::pages::Page;
use crate::ui::pages::cleaning::Cleaner;
use crate::ui::pages::parts::{listing, text_column};
use crate::ui::{Window, hero, label, paragraph, set_spoken, text_button};
use crate::utils::{Error, Result, format_day, human_size, plural};

/// Less than this is not worth a number.
const MEGABYTE: u64 = 1_000_000;

struct Found {
    generations: Vec<Generation>,
    usage: Arc<Usage>,
    /// What made each system, by its path.
    titles: HashMap<String, String>,
    /// Numbers of those beyond the newest ones.
    old: Vec<u32>,
}

impl PartialEq for Found {
    fn eq(&self, other: &Self) -> bool {
        // The usage is measured again only when the store changed.
        Arc::ptr_eq(&self.usage, &other.usage)
            && (&self.generations, &self.titles, &self.old)
                == (&other.generations, &other.titles, &other.old)
    }
}

fn find() -> Result<Found> {
    let place = SystemPaths::default();
    // Oldest first, so that the newest of the same system stays.
    let titles = history::fetch(&paths::state_path())
        .into_iter()
        .rev()
        .filter(|event| !event.after.is_empty())
        .map(|event| (event.after.clone(), event.title()))
        .collect();
    Ok(Found {
        generations: generations::list(&place),
        usage: generations::fetch_usage().map_err(Error::new)?,
        titles,
        old: cleanup::find_old_generations(&place),
    })
}

fn describe_freed(size: u64) -> String {
    if size >= MEGABYTE {
        format!("frees {}", human_size(size))
    } else {
        "frees almost nothing".into()
    }
}

fn describe_count(count: usize) -> String {
    format!("{count} generation{}", plural(count))
}

/// What the user agrees to.
fn describe_deletion(numbers: &[u32], usage: &Usage, only_used_stay: bool) -> Vec<String> {
    let (size, unused) = (usage.freed(numbers).1, usage.unused().1);
    let pronoun = if numbers.len() == 1 { "it" } else { "them" };
    let mut parts = vec![format!(
        "This deletes generation{} {}. You can no longer go back to {pronoun}.",
        plural(numbers.len()),
        format_ranges(numbers)
    )];
    if only_used_stay {
        parts.push("Only the generation in use stays, so there is nothing to go back to if the system stops working.".into());
    }
    let mut space = if size >= MEGABYTE {
        format!("About {} comes free", human_size(size))
    } else {
        "This alone frees almost nothing".into()
    };
    if unused >= MEGABYTE {
        space += &format!(
            ", plus {} of packages that nothing uses any more",
            human_size(unused)
        );
    }
    parts.push(space + ".");
    parts
}

#[derive(Clone)]
pub struct GenerationsPage(Rc<Inner>);

struct Inner {
    cleaner: Cleaner<Found>,
    /// Of those that can be deleted, by number.
    checks: RefCell<BTreeMap<u32, gtk::CheckButton>>,
    chosen: gtk::Label,
    delete: gtk::Button,
    bar: gtk::ActionBar,
}

impl GenerationsPage {
    pub fn new(window: &Window) -> Self {
        let page = Self(Rc::new_cyclic(|page: &std::rc::Weak<Inner>| {
            let act = |act: fn(&Self)| {
                let page = page.clone();
                move || {
                    if let Some(page) = page.upgrade() {
                        act(&Self(page));
                    }
                }
            };
            let delete = text_button("Delete…", &["destructive-action"], act(Self::confirm));
            let bar = gtk::ActionBar::builder().revealed(false).build();
            let chosen = label("", &["app-name", "numbers"]);
            bar.pack_start(&chosen);
            bar.pack_end(&delete);
            bar.pack_end(&text_button(
                "Clear",
                &["flat"],
                act(|page| page.select(&[])),
            ));
            Inner {
                cleaner: Cleaner::new(window, "Looking at your generations…", find),
                checks: RefCell::default(),
                chosen,
                delete,
                bar,
            }
        }));
        page.0.cleaner.root().append(&page.0.bar);
        page.0.cleaner.connect_found(clone!(
            #[weak(rename_to = page)]
            page.0,
            move |found| Self(page).show(found)
        ));
        page
    }

    fn show(&self, found: &Rc<Found>) {
        let before = self.selected();
        self.0.checks.take();
        let free: Vec<u32> = found
            .generations
            .iter()
            .filter(|generation| generation.free())
            .map(|generation| generation.number)
            .collect();
        let size = found.usage.freed(&free).1;
        let about = match free.len() {
            0 => "Only the one in use is left".into(),
            2.. if size >= MEGABYTE => format!(
                "Deleting all {} that are not in use frees {}",
                free.len(),
                human_size(size)
            ),
            _ => "You can start any of them from the boot menu".into(),
        };
        let select_old = (!found.old.is_empty()).then(|| {
            let (page, old) = (Rc::downgrade(&self.0), found.old.clone());
            let button = text_button("Select Old", &[], move || {
                if let Some(page) = page.upgrade() {
                    Self(page).select(&old);
                }
            });
            button.set_tooltip_text(Some(&format!("All but the newest {KEEP_GENERATIONS}")));
            button
        });
        let buttons: Vec<&gtk::Button> = select_old.iter().collect();

        let content = self.0.cleaner.content();
        content.append(&hero(
            &describe_count(found.generations.len()),
            &about,
            &buttons,
        ));
        let rows = found.generations.iter().map(|generation| {
            let title = found.titles.get(&*generation.path.to_string_lossy());
            self.row(generation, &found.usage, title.map_or("", String::as_str))
        });
        content.append(&listing(rows));
        let note = paragraph(
            "Generations share most of their packages, so one alone frees little and several together free more than their sum. \
             Sizes are before disk compression.",
            &["dim-label"],
        );
        note.set_margin_start(4);
        content.append(&note);
        self.select(&before);
    }

    fn row(&self, generation: &Generation, usage: &Usage, title: &str) -> adw::ActionRow {
        let number = generation.number;
        let kernel = if generation.kernel.is_empty() {
            String::new()
        } else {
            format!("Linux {}", generation.kernel)
        };
        let about: Vec<&str> = [title, &generation.system, &kernel]
            .into_iter()
            .filter(|text| !text.is_empty())
            .collect();
        let row = new_fact(
            &format!("{number} · {}", format_day(generation.time)),
            &about.join(" · "),
        );
        let check = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .sensitive(generation.free())
            .build();
        set_spoken(&check, &format!("Select generation {number}"));
        row.add_prefix(&check);
        if generation.free() {
            check.connect_toggled(clone!(
                #[weak(rename_to = page)]
                self.0,
                move |_| Self(page).show_selected()
            ));
            row.set_activatable_widget(Some(&check));
            self.0.checks.borrow_mut().insert(number, check);
        }

        let whole_text = |text: &str, classes: &[&str], tooltip: Option<&str>| {
            let shown = label(text, classes);
            shown.set_xalign(1.0);
            shown.set_ellipsize(pango::EllipsizeMode::None);
            shown.set_tooltip_text(tooltip);
            shown
        };
        let sizes = text_column();
        sizes.set_hexpand(false);
        sizes.append(&if generation.free() {
            let freed = describe_freed(usage.freed(&[number]).1);
            whole_text(&freed, &["numbers"], None)
        } else {
            whole_text(
                generation.state(),
                &["version-new"],
                Some("In use, so it cannot be deleted"),
            )
        });
        if let Some(whole) = usage.whole.get(&number).filter(|whole| **whole > 0) {
            sizes.append(&whole_text(
                &format!("{} in total", human_size(*whole)),
                &["caption", "dim-label", "numbers"],
                Some("With all its packages, also the ones other generations share"),
            ));
        }
        row.add_suffix(&sizes);
        row
    }

    fn selected(&self) -> Vec<u32> {
        let checks = self.0.checks.borrow();
        let active = checks.iter().filter(|(_, check)| check.is_active());
        active.map(|(number, _)| *number).collect()
    }

    fn select(&self, numbers: &[u32]) {
        // Each change comes back to `show_selected`.
        let checks = self.0.checks.borrow().clone();
        for (number, check) in checks {
            check.set_active(numbers.contains(&number));
        }
        self.show_selected();
    }

    fn show_selected(&self) {
        let numbers = self.selected();
        if let Some(found) = self.0.cleaner.found().filter(|_| !numbers.is_empty()) {
            let freed = describe_freed(found.usage.freed(&numbers).1);
            self.0
                .chosen
                .set_label(&format!("{} selected · {freed}", numbers.len()));
        }
        self.0
            .bar
            .set_revealed(!numbers.is_empty() && !self.0.cleaner.working());
    }

    fn confirm(&self) {
        let numbers = self.selected();
        let Some(found) = self.0.cleaner.found().filter(|_| !numbers.is_empty()) else {
            return;
        };
        let count = describe_count(numbers.len());
        let all = numbers.len() == self.0.checks.borrow().len();
        let question = Proposal::new(
            format!("Delete {count}?"),
            &describe_deletion(&numbers, &found.usage, all),
            "Delete",
            ("", String::new()),
        );
        let item = CleanupItem {
            count: found.usage.freed(&numbers).0 + found.usage.unused().0,
            versions: numbers,
            ..CleanupItem::new(CleanupKind::Versions, &count, "", &question.text)
        };
        let page = self.clone();
        self.0.cleaner.window().dialog(&question, true, move |yes| {
            if yes
                && page
                    .0
                    .cleaner
                    .clean(item.clone(), &format!("Deleting {count}"))
            {
                page.0.checks.take();
                page.show_selected();
            }
        });
    }
}

impl Page for GenerationsPage {
    fn widget(&self) -> gtk::Widget {
        self.0.cleaner.root().clone().upcast()
    }

    fn loaded(&self) -> bool {
        self.0.cleaner.loaded()
    }

    fn refresh(&self) {
        self.0.cleaner.refresh();
    }

    fn set_busy(&self, busy: bool) {
        self.0.delete.set_sensitive(!busy);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_user_agrees_to() {
        let text = describe_deletion(&[4, 5, 6], &Usage::default(), true).join(" ");
        assert_eq!(
            text,
            "This deletes generations 4–6. You can no longer go back to them. \
             Only the generation in use stays, so there is nothing to go back to if the system stops working. \
             This alone frees almost nothing."
        );
        assert_eq!(describe_freed(5_000_000), "frees 5.0 MB");
    }
}
