use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;

use crate::config::paths;
use crate::nix::cleanup::delete_folders;
use crate::structures::Proposal;
use crate::ui::dialogs::{new_fact, new_list};
use crate::ui::{Window, clear, label, paragraph, run_in_background, text_button};
use crate::utils::{Result, human_size_or};

/// The settings and files of a removed app, to pick what is deleted.
#[derive(Clone)]
pub struct LeftFolders {
    pub root: gtk::Box,
    window: Window,
}

type Folders = Vec<(PathBuf, u64)>;

fn shorten(folder: &Path) -> String {
    folder.strip_prefix(paths::home()).map_or_else(
        |_| folder.display().to_string(),
        |short| format!("~/{}", short.display()),
    )
}

fn indented(text: &str, classes: &[&str]) -> gtk::Label {
    let text = paragraph(text, classes);
    text.set_margin_start(4);
    text
}

impl LeftFolders {
    pub fn new(window: &Window, folders: Folders) -> Self {
        let this = Self {
            root: gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(8)
                .build(),
            window: window.clone(),
        };
        this.show(folders);
        this
    }

    fn show(&self, folders: Folders) {
        clear(&self.root);
        let heading = label("Its settings and files", &["heading"]);
        heading.set_margin_start(4);
        self.root.append(&heading);
        self.root.append(&indented(
            "They are kept in case you install it again. Pick what to delete.",
            &["dim-label"],
        ));

        let (list, mut checks) = (new_list(), Vec::new());
        for (folder, size) in folders {
            let check = gtk::CheckButton::builder()
                .valign(gtk::Align::Center)
                .build();
            let row = new_fact(&shorten(&folder), &human_size_or(size, "Empty"));
            row.add_prefix(&check);
            row.set_activatable_widget(Some(&check));
            list.append(&row);
            checks.push((folder, size, check));
        }
        let checks = Rc::new(checks);

        // The boxes hold no handler that leads back to them but through the
        // button, which goes away with this list.
        let (asking, picked) = (self.downgrade(), checks.clone());
        let delete = text_button("Delete Selected…", &["destructive-action"], move || {
            let (chosen, left): (Vec<_>, Vec<_>) =
                picked.iter().partition(|(_, _, check)| check.is_active());
            let folders = |picked: Vec<&(PathBuf, u64, gtk::CheckButton)>| -> Folders {
                let plain = picked
                    .into_iter()
                    .map(|(folder, size, _)| (folder.clone(), *size));
                plain.collect()
            };
            if let Some(this) = asking() {
                this.ask(folders(chosen), folders(left));
            }
        });
        delete.set_halign(gtk::Align::Start);
        delete.set_sensitive(false);
        let boxes: Vec<_> = checks
            .iter()
            .map(|(_, _, check)| check.downgrade())
            .collect();
        for (_, _, check) in checks.iter() {
            let (boxes, delete) = (boxes.clone(), delete.downgrade());
            check.connect_toggled(move |_| {
                let mut boxes = boxes.iter().filter_map(|check| check.upgrade());
                if let Some(delete) = delete.upgrade() {
                    delete.set_sensitive(boxes.any(|check| check.is_active()));
                }
            });
        }
        self.root.append(&list);
        self.root.append(&delete);
    }

    /// A way back to this that does not keep it.
    fn downgrade(&self) -> impl Fn() -> Option<Self> + 'static {
        let (root, window) = (self.root.downgrade(), self.window.clone());
        move || {
            root.upgrade().map(|root| Self {
                root,
                window: window.clone(),
            })
        }
    }

    fn ask(&self, chosen: Folders, left: Folders) {
        let names: Vec<String> = chosen.iter().map(|(folder, _)| shorten(folder)).collect();
        let question = Proposal::new(
            "Delete these files?".into(),
            &[names.join("\n"), "This cannot be undone.".into()],
            "Delete",
            ("", String::new()),
        );
        let this = self.clone();
        self.window.dialog(&question, true, move |yes| {
            if yes {
                this.delete(&chosen, left.clone());
            }
        });
    }

    fn delete(&self, chosen: &Folders, left: Folders) {
        let folders: Vec<PathBuf> = chosen.iter().map(|(folder, _)| folder.clone()).collect();
        let this = self.clone();
        run_in_background(
            move || Ok(delete_folders(&folders)?),
            move |result: Result<()>| this.show_result(result, left),
        );
    }

    fn show_result(&self, result: Result<()>, left: Folders) {
        let text = match result {
            Ok(()) if !left.is_empty() => return self.show(left),
            Ok(()) => indented("Its settings and files are deleted.", &["dim-label"]),
            Err(error) => indented(
                &format!("Not everything could be deleted: {error}"),
                &["error"],
            ),
        };
        clear(&self.root);
        self.root.append(&text);
    }
}
