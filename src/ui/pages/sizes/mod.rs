//! The Sizes page: what takes the space, as a list and as rings.

mod list;
mod rings;
mod share;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gtk::prelude::*;

use crate::nix::sizes::{self, SYSTEM, Sizes};
use crate::structures::{PackageNode, PartKind, SizePart};
use crate::ui::dialogs::RemoveDialog;
use crate::ui::pages::Page;
use crate::ui::pages::colors::{SLOTS, Slot};
use crate::ui::pages::parts::column;
use crate::ui::pages::sizes::list::{Row, SizeList, describe_size};
use crate::ui::pages::sizes::rings::Rings;
use crate::ui::{Window, clear, hero, icon_button, page_box, run_in_background, text_button};
use crate::utils::{Error, Result, human_size, join_some, resolve, unique};

/// Results shown for a search.
const MOST: usize = 300;

/// Colours of a part's direct children, none for groups.
fn slots(root: &SizePart) -> Vec<Slot> {
    let mut next = 0..SLOTS;
    let slot = |part: &Arc<SizePart>| part.package().and_then(|_| next.next());
    root.parts.iter().map(slot).collect()
}

fn share(size: u64, whole: u64) -> f64 {
    size as f64 / whole.max(1) as f64
}

/// The installed packages, measured.
struct Measured {
    data: Sizes,
    /// Its store path.
    system: String,
    top: Arc<SizePart>,
    /// Where each package is below the top.
    places: HashMap<usize, Arc<SizePart>>,
}

impl Measured {
    fn new(data: Sizes, system: String) -> Self {
        let top = Arc::new(data.overview(&system));
        let (mut places, mut stack) = (HashMap::new(), vec![top.clone()]);
        while let Some(part) = stack.pop() {
            stack.extend(part.parts.iter().cloned());
            if let Some(place) = part.package() {
                places.insert(place, part);
            }
        }
        Self {
            data,
            system,
            top,
            places,
        }
    }

    /// Bytes that only a package needs.
    fn alone(&self, place: usize) -> Option<u64> {
        self.places.get(&place).map(|part| part.size)
    }

    /// An app shows what only it needs next to one group of what it shares;
    /// any other package shows all it needs.
    fn inside(&self, place: usize) -> SizePart {
        match self.places.get(&place) {
            Some(part) if self.data.nodes[place].app => self.data.inside(part),
            _ => self.data.tree(place),
        }
    }

    fn row(&self, part: &Arc<SizePart>, whole: u64, slot: Slot) -> Row {
        Row {
            share: share(part.size, whole),
            full: part.package().map(|place| self.data.full(place)),
            part: part.clone(),
            slot,
            itself: false,
        }
    }

    fn rows_below(&self, row: &Row) -> Vec<Row> {
        if row.itself {
            return Vec::new();
        }
        let parts = row.part.parts.iter();
        parts
            .map(|part| self.row(part, row.part.size, row.slot))
            .collect()
    }

    fn rows(&self, root: &Arc<SizePart>) -> Vec<Row> {
        let mut rows: Vec<Row> = root
            .parts
            .iter()
            .zip(slots(root))
            .map(|(part, slot)| self.row(part, root.size, slot))
            .collect();
        if root.own > 0 && !rows.is_empty() {
            rows.push(Row {
                part: root.clone(),
                share: share(root.own, root.size),
                slot: None,
                full: None,
                itself: true,
            });
            rows.sort_by_key(|row| std::cmp::Reverse(row.size()));
        }
        rows
    }

    /// Apps first, the largest first.
    fn search(&self, query: &str) -> Vec<Row> {
        let nodes = self.data.nodes.iter().enumerate();
        let mut found: Vec<(usize, &PackageNode, u64)> = nodes
            .filter(|(_, node)| node.name.to_lowercase().contains(query))
            .map(|(place, node)| (place, node, self.alone(place).unwrap_or(node.own)))
            .collect();
        found.sort_by_key(|(_, node, size)| (!node.app, std::cmp::Reverse(*size)));
        found.truncate(MOST);
        let part = |(place, node, size): (usize, &PackageNode, u64)| {
            let part = SizePart {
                version: node.version.clone(),
                own: node.own,
                size,
                ..SizePart::group(PartKind::Package(place), &node.name)
            };
            self.row(&Arc::new(part), self.top.size, None)
        };
        found.into_iter().map(part).collect()
    }

    /// The title of an opened part, and what there is to say about it.
    fn describe(&self, root: &SizePart) -> (String, String) {
        let place = match root.is {
            PartKind::System => {
                return (
                    format!("{} installed", human_size(root.size)),
                    format!(
                        "{} apps and tools. Size counts what only that app needs; \
                         With shared adds what other apps need too. Click one to look inside.",
                        self.data.nodes.iter().filter(|node| node.app).count()
                    ),
                );
            }
            PartKind::Shared | PartKind::NixOs => {
                let text = if root.is == PartKind::Shared {
                    "Packages that more than one app needs, so removing one app does not free them."
                } else {
                    "The kernel, services and settings, without the apps."
                };
                let title = format!("{}: {}", root.name, human_size(root.size));
                return (title, text.into());
            }
            PartKind::Package(place) => place,
        };
        let (app, only) = (self.data.nodes[place].app, self.alone(place));
        let mut text = match only {
            Some(only) if app => {
                let mut text = format!("{} is only for this app.", describe_size(only));
                let shared = root.size.saturating_sub(only);
                if shared > 1_000_000 {
                    text += &format!(
                        " It also uses {} that other apps or NixOS need too. \
                         That part is on the disk once, so removing this app does not free it.",
                        describe_size(shared)
                    );
                }
                text
            }
            only => {
                let mut text = format!("{} with everything it needs", describe_size(root.size));
                if let Some(only) = only.filter(|only| *only < root.size) {
                    text += &format!(", {} of it only for this package", describe_size(only));
                }
                text + "."
            }
        };
        let users = self.data.used_by(place);
        let users = unique(users.into_iter().map(|user| user.name.clone()));
        text += &match (users.is_empty(), app) {
            (true, true) => " No other app uses it.".into(),
            (true, false) => " NixOS itself uses it.".into(),
            _ => format!(" Used by {}.", join_some(&users, 6)),
        };
        let title = format!("{} {}", root.name, root.version);
        (title.trim().into(), text)
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nix::sizes::tests::{graph, path};

    fn measured() -> Measured {
        let data = graph(
            &[
                ("nixos-system-1", 1, &["one-1.0", "two-2.0"]),
                ("one-1.0", 10_000_000, &["lib-3", "data-5"]),
                ("two-2.0", 20_000_000, &["lib-3"]),
                ("lib-3", 5_000_000, &[]),
                ("data-5", 4_000_000, &[]),
            ],
            &[&["one-1.0"], &["two-2.0"]],
        );
        Measured::new(data, path("nixos-system-1"))
    }

    #[test]
    fn what_is_said_about_an_app() {
        let found = measured();
        let place = found.data.find(&path("one-1.0")).unwrap();
        let (title, text) = found.describe(&found.inside(place));
        assert_eq!(title, "one 1.0");
        assert_eq!(
            text,
            "14.0 MB is only for this app. It also uses 5.0 MB that other apps or NixOS need too. \
             That part is on the disk once, so removing this app does not free it. No other app uses it."
        );
        let place = found.data.find(&path("lib-3")).unwrap();
        let (_, text) = found.describe(&found.inside(place));
        assert_eq!(text, "5.0 MB with everything it needs. Used by one, two.");
    }

    #[test]
    fn rows_of_a_package_and_of_a_search() {
        let found = measured();
        let place = found.data.find(&path("one-1.0")).unwrap();
        let rows = found.rows(&Arc::new(found.inside(place)));
        let shown: Vec<(bool, u64)> = rows.iter().map(|row| (row.itself, row.size())).collect();
        assert_eq!(
            shown,
            [(true, 10_000_000), (false, 5_000_000), (false, 4_000_000)]
        );
        let names: Vec<String> = found
            .search("o")
            .iter()
            .map(|row| row.part.name.clone())
            .collect();
        assert_eq!(names, ["two", "one", "nixos-system"]);
    }
}
