//! The Sizes page: what takes the space, as a list and as rings.

mod list;
mod measured;
mod rings;
mod share;

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gtk::prelude::*;

use crate::nix::sizes::{self, SYSTEM};
use crate::structures::{PackageNode, SizePart};
use crate::ui::dialogs::RemoveDialog;
use crate::ui::pages::Page;
use crate::ui::pages::parts::column;
use crate::ui::pages::sizes::list::{SizeList, describe_size};
use crate::ui::pages::sizes::measured::Measured;
use crate::ui::pages::sizes::rings::Rings;
use crate::ui::{Window, clear, hero, icon_button, page_box, run_in_background, text_button};
use crate::utils::{Error, Result, resolve};

#[derive(Clone)]
pub struct SizesPage(Rc<Inner>);

struct Inner {
    window: Window,
    stack: gtk::Stack,
    /// Shown while there is nothing else.
    message: gtk::Box,
    back: gtk::Button,
    titles: gtk::Box,
    search: gtk::SearchEntry,
    split: gtk::Box,
    list: SizeList,
    rings: Rings,
    loaded: Cell<bool>,
    loading: Cell<bool>,
    measured: RefCell<Option<Rc<Measured>>>,
    /// What is opened, and what was before.
    root: RefCell<Option<Arc<SizePart>>>,
    history: RefCell<Vec<Arc<SizePart>>>,
}

impl SizesPage {
    pub fn new(window: &Window) -> Self {
        Self(Rc::new_cyclic(|page| Inner::new(window, page)))
    }

    fn measured(&self) -> Option<Rc<Measured>> {
        self.0.measured.borrow().clone()
    }

    fn root(&self) -> Option<Arc<SizePart>> {
        self.0.root.borrow().clone()
    }

    fn fill(&self) {
        let (Some(measured), Some(root)) = (self.measured(), self.root()) else {
            return;
        };
        let query = self.0.search.text().trim().to_lowercase();
        self.0.list.show(if query.is_empty() {
            measured.rows(&root)
        } else {
            measured.search(&query)
        });
    }

    fn open(&self, part: &Arc<SizePart>) {
        let (Some(measured), Some(root)) = (self.measured(), self.root()) else {
            return;
        };
        if Arc::ptr_eq(part, &root) {
            return;
        }
        self.0.history.borrow_mut().push(root);
        match part.package() {
            Some(place) => self.show(Arc::new(measured.inside(place))),
            None => self.show(part.clone()),
        }
    }

    fn up(&self) {
        if !self.0.search.text().is_empty() {
            self.0.search.set_text("");
            return;
        }
        let before = self.0.history.borrow_mut().pop();
        if let Some(root) = before {
            self.show(root);
        }
    }

    fn show(&self, root: Arc<SizePart>) {
        self.0.rings.show(&root);
        self.0.root.replace(Some(root));
        self.show_title();
        if !self.0.search.text().is_empty() {
            self.0.search.set_text("");
        }
        self.fill();
    }

    fn show_title(&self) {
        let (Some(measured), Some(root)) = (self.measured(), self.root()) else {
            return;
        };
        let inner = &self.0;
        inner.back.set_visible(!inner.history.borrow().is_empty());
        clear(&inner.titles);
        let (title, text) = measured.describe(&root);
        inner.titles.append(&hero(&title, &text, &[]));
        if let Some(place) = self.opened_app() {
            let frees = measured.alone(place).unwrap_or(0);
            let node = &measured.data.nodes[place];
            inner.titles.append(&self.remove_button(node, frees));
        }
    }

    fn opened_app(&self) -> Option<usize> {
        let place = self.root()?.package()?;
        self.measured()?.data.nodes[place].app.then_some(place)
    }

    /// Says how much space it frees.
    fn remove_button(&self, node: &PackageNode, frees: u64) -> gtk::Button {
        let text = if frees > 1_000_000 {
            format!("Remove · frees {}", describe_size(frees))
        } else {
            "Remove".into()
        };
        let (window, name, path) = (self.0.window.clone(), node.name.clone(), node.id.clone());
        let button = text_button(&text, &[], move || {
            RemoveDialog::new(&window, &name, &path).present();
        });
        button.set_sensitive(!self.0.window.busy());
        button.set_halign(gtk::Align::Start);
        button.set_margin_start(4);
        button.set_tooltip_text(Some(
            "Takes it out of your configuration. You see the changes before anything happens.",
        ));
        button
    }

    fn tell(&self, title: &str, text: &str) {
        clear(&self.0.message);
        self.0.message.append(&hero(title, text, &[]));
        self.0.stack.set_visible_child_name("message");
    }

    fn finish(&self, result: Result<Option<Measured>>) {
        self.0.loading.set(false);
        match result {
            Err(error) => self.tell("Could not measure the installed apps", &error.to_string()),
            Ok(None) => (),
            Ok(Some(measured)) => {
                let top = measured.top.clone();
                self.0.measured.replace(Some(Rc::new(measured)));
                self.0.history.take();
                self.show(top);
                self.0.stack.set_visible_child_name("sizes");
            }
        }
    }
}

impl Inner {
    fn new(window: &Window, page: &Weak<Self>) -> Self {
        let page_now = {
            let page = page.clone();
            move || page.upgrade().map(SizesPage)
        };
        let up = {
            let page = page_now.clone();
            move || {
                if let Some(page) = page() {
                    page.up();
                }
            }
        };
        let open = {
            let page = page_now.clone();
            move |part: &Arc<SizePart>| {
                if let Some(page) = page() {
                    page.open(part);
                }
            }
        };

        let back = icon_button("go-previous-symbolic", "Back", up.clone());
        let titles = column(6);
        titles.set_hexpand(true);
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Find a package")
            .valign(gtk::Align::Center)
            .width_chars(16)
            .build();
        let head = gtk::Box::builder()
            .spacing(8)
            .margin_top(6)
            .margin_bottom(10)
            .margin_start(12)
            .margin_end(16)
            .build();
        head.append(&back);
        head.append(&titles);
        head.append(&search);

        let below = page_now.clone();
        let list = SizeList::new(
            move |row| {
                let measured = below().and_then(|page| page.measured());
                measured.map_or_else(Vec::new, |measured| measured.rows_below(row))
            },
            open.clone(),
        );
        let rings = Rings::new(open, up);
        rings.set_margin_end(12);
        let port = gtk::ScrolledWindow::builder()
            .child(&list.view)
            .hexpand(true)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let split = gtk::Box::builder()
            .spacing(12)
            .homogeneous(true)
            .vexpand(true)
            .build();
        split.append(&port);
        split.append(&rings);
        let content = column(0);
        content.append(&head);
        content.append(&split);

        let message = page_box();
        let stack = gtk::Stack::builder().vexpand(true).build();
        stack.add_named(&message, Some("message"));
        stack.add_named(&content, Some("sizes"));
        search.connect_search_changed(move |_| {
            if let Some(page) = page_now() {
                page.fill();
            }
        });

        Self {
            window: window.clone(),
            stack,
            message,
            back,
            titles,
            search,
            split,
            list,
            rings,
            loaded: Cell::default(),
            loading: Cell::default(),
            measured: RefCell::default(),
            root: RefCell::default(),
            history: RefCell::default(),
        }
    }
}

impl Page for SizesPage {
    fn widget(&self) -> gtk::Widget {
        self.0.stack.clone().upcast()
    }

    fn loaded(&self) -> bool {
        self.0.loaded.get()
    }

    fn refresh(&self) {
        self.0.loaded.set(true);
        if self.0.loading.replace(true) {
            return;
        }
        let known = self.measured().map(|measured| measured.system.clone());
        if known.is_none() {
            self.tell("Measuring the installed apps…", "");
        }
        let work = move || {
            let system = Path::new(SYSTEM);
            // An installed system never changes.
            if known.is_some_and(|known| resolve(system) == Path::new(&known)) {
                return Ok(None);
            }
            let (data, system) = sizes::fetch(system).map_err(Error::new)?;
            Ok(Some(Measured::new(data, system)))
        };
        let page = self.clone();
        run_in_background(work, move |result| page.finish(result));
    }

    fn set_busy(&self, _busy: bool) {
        if self.opened_app().is_some() {
            self.show_title();
        }
    }

    /// The rings go below the list.
    fn set_narrow(&self, narrow: bool) {
        self.0.split.set_orientation(if narrow {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        });
    }

    fn apps_changed(&self, shown: bool) {
        if shown {
            self.refresh();
        }
    }
}
