//! The Clean Up page.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;
use gtk::pango;

use crate::nix::cleanup;
use crate::nix::space::disk_space;
use crate::structures::{CleanupItem, CleanupKind, Proposal};
use crate::ui::pages::Page;
use crate::ui::pages::cleaning::Cleaner;
use crate::ui::pages::parts::{listing, text_column};
use crate::ui::{Window, hero, label, paragraph, set_spoken, text_button};
use crate::utils::{Error, Result, human_size};

type Buttons = Rc<RefCell<Vec<gtk::Button>>>;

#[derive(Clone)]
pub struct CleanPage {
    cleaner: Cleaner<Vec<CleanupItem>>,
    buttons: Buttons,
}

/// Old versions can be what holds the removed apps: that space counts once.
fn total_size(items: &[CleanupItem]) -> u64 {
    let holds = |item: &&CleanupItem| {
        matches!(item.what, CleanupKind::Holding | CleanupKind::Generations)
    };
    let size = |item: &CleanupItem| item.size.unwrap_or(0);
    let held = items.iter().filter(holds).map(size).max().unwrap_or(0);
    let others = items.iter().filter(|item| !holds(item)).map(size);
    held + others.sum::<u64>()
}

fn find() -> Result<Vec<CleanupItem>> {
    cleanup::scan().map_err(Error::new)
}

impl CleanPage {
    pub fn new(window: &Window) -> Self {
        let page = Self {
            cleaner: Cleaner::new(window, "Looking for things to clean…", find),
            buttons: Buttons::default(),
        };
        let (cleaner, buttons) = (page.cleaner.clone(), page.buttons.clone());
        page.cleaner.connect_found(move |items| {
            let page = Self {
                cleaner: cleaner.clone(),
                buttons: buttons.clone(),
            };
            page.show(items);
        });
        page
    }

    fn show(&self, items: &[CleanupItem]) {
        self.buttons.take();
        let content = self.cleaner.content();
        let title = match total_size(items) {
            0 => "Nothing to clean".into(),
            total => format!("Up to {} can be cleaned", human_size(total)),
        };
        let disk = disk_space(Path::new("/nix"));
        let about = disk.as_ref().map_or(String::new(), |disk| {
            format!("{} free of {}", human_size(disk.free), human_size(disk.total))
        });
        content.append(&hero(&title, &about, &[]));
        if let Some(disk) = disk {
            let bar = gtk::LevelBar::builder()
                .min_value(0.0)
                .max_value(1.0)
                .value(disk.used as f64 / disk.total.max(1) as f64)
                .build();
            set_spoken(&bar, "Used disk space");
            content.append(&bar);
        }
        content.append(&listing(items.iter().map(|item| self.row(item))));
        let note = paragraph(
            "Sizes are before disk compression, so less space may come free.",
            &["dim-label"],
        );
        note.set_margin_start(4);
        content.append(&note);
        self.set_busy(self.cleaner.window().busy());
    }

    fn row(&self, item: &CleanupItem) -> gtk::ListBoxRow {
        let text = text_column();
        text.append(&label(&item.title, &["app-name"]));
        text.append(&paragraph(&item.about, &["dim-label"]));
        if !item.detail.is_empty() && !item.empty() {
            text.append(&paragraph(
                &item.detail,
                &["caption", "dim-label", "numbers"],
            ));
        }
        let row = gtk::Box::builder()
            .spacing(12)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(14)
            .margin_end(14)
            .build();
        row.append(&text);
        if item.empty() {
            row.append(&label("Clean", &["dim-label"]));
        } else {
            if let Some(size) = item.size.filter(|size| *size > 0) {
                let size = label(&human_size(size), &["app-name", "numbers"]);
                size.set_ellipsize(pango::EllipsizeMode::None);
                row.append(&size);
            }
            if item.later.is_empty() {
                row.append(&self.clean_button(item));
            } else {
                let later = label(&item.later, &["dim-label"]);
                later.set_tooltip_text(Some("The system that is running now still contains it"));
                row.append(&later);
            }
        }
        gtk::ListBoxRow::builder()
            .child(&row)
            .activatable(false)
            .selectable(false)
            .build()
    }

    fn clean_button(&self, item: &CleanupItem) -> gtk::Button {
        let (page, asked) = (self.clone(), item.clone());
        let button = text_button("Clean…", &[], move || page.confirm(&asked));
        set_spoken(&button, &format!("Clean {}", item.title));
        self.buttons.borrow_mut().push(button.clone());
        button
    }

    fn confirm(&self, item: &CleanupItem) {
        let lower = item.title.to_lowercase().replace("nix", "Nix");
        let name = if matches!(item.what, CleanupKind::NixCache | CleanupKind::Own) {
            item.title.clone()
        } else {
            let mut rest = item.title.chars();
            rest.next().map_or(String::new(), |first| {
                first.to_lowercase().chain(rest).collect()
            })
        };
        let question = Proposal::new(
            format!("Clean {lower}?"),
            std::slice::from_ref(&item.warning),
            "Clean",
            ("", String::new()),
        );
        let (cleaner, item) = (self.cleaner.clone(), item.clone());
        self.cleaner.window().dialog(
            &question,
            true,
            move |yes| {
                if yes {
                    cleaner.clean(item.clone(), &format!("Cleaning {name}"));
                }
            },
        );
    }
}

impl Page for CleanPage {
    fn widget(&self) -> gtk::Widget {
        self.cleaner.root().clone().upcast()
    }

    fn loaded(&self) -> bool {
        self.cleaner.loaded()
    }

    fn refresh(&self) {
        self.cleaner.refresh();
    }

    fn set_busy(&self, busy: bool) {
        for button in self.buttons.borrow().iter() {
            button.set_sensitive(!busy);
        }
    }
}
