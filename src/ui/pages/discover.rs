//! Discover: find an app in nixpkgs and install it.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib::{self, clone};

use crate::config::{paths, registry};
use crate::nix::catalog;
use crate::structures::CatalogPackage;
use crate::ui::pages::Page;
use crate::ui::pages::open::{find_status, open_app, open_link, open_package};
use crate::ui::pages::parts::{column, dim_image, listing, section, text_column};
use crate::ui::{
    Window, app_tile, clear, hero, label, page_box, paragraph, run_in_background, scrolled,
    set_spoken, text_button,
};
use crate::utils::{Error, Result, is_match, plural, regex, thousands};

/// Results shown for a search.
const MOST: usize = 60;

/// What Enter opens.
#[derive(Clone)]
enum First {
    Link(String),
    Package(CatalogPackage),
}

#[derive(Clone)]
pub struct DiscoverPage(Rc<Inner>);

struct Inner {
    window: Window,
    root: gtk::Box,
    entry: gtk::SearchEntry,
    port: gtk::ScrolledWindow,
    content: gtk::Box,
    packages: RefCell<Option<Rc<Vec<CatalogPackage>>>>,
    loading: Cell<bool>,
    error: RefCell<Option<Error>>,
    first: RefCell<Option<First>>,
}

impl DiscoverPage {
    pub fn new(window: &Window) -> Self {
        let entry = gtk::SearchEntry::builder()
            .placeholder_text("Search nixpkgs, or paste a GitHub link")
            .search_delay(150)
            .build();
        set_spoken(&entry, "Search apps");
        let clamp = adw::Clamp::builder()
            .child(&entry)
            .maximum_size(640)
            .margin_top(14)
            .margin_bottom(4)
            .margin_start(16)
            .margin_end(16)
            .build();
        let content = page_box();
        let port = scrolled(&content);
        port.set_vexpand(true);
        let root = column(0);
        root.append(&clamp);
        root.append(&port);

        let page = Self(Rc::new(Inner {
            window: window.clone(),
            root,
            entry,
            port,
            content,
            packages: RefCell::default(),
            loading: Cell::default(),
            error: RefCell::default(),
            first: RefCell::default(),
        }));
        page.0
            .entry
            .connect_search_changed(page.handler(Self::show));
        page.0
            .entry
            .connect_activate(page.handler(Self::open_first));
        page
    }

    fn handler<T>(&self, act: fn(&Self)) -> impl Fn(&T) + 'static {
        clone!(
            #[weak(rename_to = page)]
            self.0,
            move |_: &T| act(&Self(page))
        )
    }

    fn load(&self, fetch: fn(&Path) -> Result<Vec<CatalogPackage>>) {
        if self.0.loading.replace(true) {
            return;
        }
        self.0.error.take();
        self.show();
        let page = self.clone();
        run_in_background(
            move || fetch(&paths::state_path()),
            move |result| page.finish(result),
        );
    }

    fn finish(&self, result: Result<Vec<CatalogPackage>>) {
        self.0.loading.set(false);
        match result {
            Ok(packages) => {
                self.0.packages.replace(Some(Rc::new(packages)));
            }
            Err(error) => {
                if self.loaded() {
                    self.0
                        .window
                        .toast(&format!("The list of apps could not be refreshed: {error}"));
                }
                self.0.error.replace(Some(error));
            }
        }
        self.show();
    }

    /// What fits the search, with which ones are installed now.
    fn show(&self) {
        let inner = &self.0;
        clear(&inner.content);
        inner.first.take();
        let text = inner.entry.text();
        let text = text.trim();
        let packages = inner.packages.borrow().clone();
        if is_match(
            regex!(r"\A(?:https?://)?(?:www\.)?github\.com/[\w.-]+/[\w.-]+\S*\z"),
            text,
        ) {
            self.show_link(text);
        } else if let Some(packages) = packages {
            self.show_packages(&packages, text);
        } else if inner.loading.get() {
            inner.content.append(&hero(
                "Getting the list of apps…",
                "About 11 MB, once a week. Searching then works on this computer.",
                &[],
            ));
            let spinner = adw::Spinner::builder()
                .width_request(32)
                .height_request(32)
                .halign(gtk::Align::Center)
                .build();
            inner.content.append(&spinner);
        } else {
            let reason = inner.error.borrow().as_ref().map(ToString::to_string);
            let load = self.handler(|page| page.load(catalog::fetch));
            inner.content.append(&hero(
                "Could not get the list of apps",
                &reason.unwrap_or_default(),
                &[&text_button("Try Again", &["pill"], move || load(&()))],
            ));
        }
        inner.port.vadjustment().set_value(0.0);
    }

    fn show_packages(&self, packages: &[CatalogPackage], text: &str) {
        let content = &self.0.content;
        if text.is_empty() {
            for (title, packages) in catalog::picks(packages) {
                self.append_section(title, packages);
            }
            let count = thousands(packages.len() as u64);
            let more = paragraph(
                &format!("{count} packages from nixpkgs. Search to see the others."),
                &["dim-label", "caption"],
            );
            more.set_margin_start(4);
            content.append(&more);
            return;
        }
        let found = catalog::search(packages, text, MOST);
        if found.is_empty() {
            content.append(&hero(
                "Nothing found",
                "Try another word. An app that is not in nixpkgs can be added from its GitHub link: paste it above.",
                &[],
            ));
            return;
        }
        let more = if found.len() == MOST { "+" } else { "" };
        let title = format!("{}{more} result{}", found.len(), plural(found.len()));
        self.append_section(&title, found);
    }

    fn append_section(&self, title: &str, packages: Vec<&CatalogPackage>) {
        let packages: Vec<CatalogPackage> = packages.into_iter().cloned().collect();
        let mut first = self.0.first.borrow_mut();
        if first.is_none() {
            *first = packages.first().cloned().map(First::Package);
        }
        let list = listing(packages.iter().map(package_row));
        self.0.content.append(&section(title, &list, None));
        let window = self.0.window.clone();
        list.connect_row_activated(move |_, row| {
            let place = usize::try_from(row.index()).ok();
            if let Some(package) = place.and_then(|place| packages.get(place)) {
                choose(&window, package);
            }
        });
    }

    fn show_link(&self, link: &str) {
        self.0.first.replace(Some(First::Link(link.into())));
        let open = self.handler(Self::open_first);
        let button = text_button("Continue", &["pill", "suggested-action"], move || open(&()));
        button.set_sensitive(!self.0.window.busy());
        self.0.content.append(&hero(
            "Add from GitHub",
            "Claude or Codex writes the package. It is built and tried out before anything is installed.",
            &[&button],
        ));
    }

    /// Enter opens what is on top.
    fn open_first(&self) {
        let window = &self.0.window;
        let first = self.0.first.borrow().clone();
        match first {
            Some(First::Link(link)) if !window.busy() => open_link(window, &link),
            Some(First::Package(package)) if !self.0.entry.text().trim().is_empty() => {
                choose(window, &package);
            }
            _ => (),
        }
    }
}

impl Page for DiscoverPage {
    fn widget(&self) -> gtk::Widget {
        self.0.root.clone().upcast()
    }

    /// Whether the packages are there.
    fn loaded(&self) -> bool {
        self.0.packages.borrow().is_some()
    }

    fn refresh(&self) {
        self.load(catalog::refresh);
    }

    fn open(&self) {
        if !self.loaded() {
            self.load(catalog::fetch);
        }
        self.0.entry.grab_focus();
    }

    /// Says which ones are installed.
    fn apps_changed(&self, _shown: bool) {
        if self.loaded() {
            self.show();
        }
    }
}

fn package_row(package: &CatalogPackage) -> gtk::ListBoxRow {
    let version = label(&package.version, &["dim-label", "numbers", "caption"]);
    version.set_valign(gtk::Align::Baseline);
    let name = gtk::Box::builder().spacing(8).build();
    name.append(&label(&package.name, &["app-name"]));
    name.append(&version);
    let about = if package.summary.is_empty() {
        &package.attribute
    } else {
        &package.summary
    };
    let text = text_column();
    text.append(&name);
    text.append(&label(about, &["dim-label"]));

    let row = gtk::Box::builder()
        .spacing(12)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(14)
        .margin_end(14)
        .build();
    row.append(&app_tile(&package.name, false, false));
    row.append(&text);
    if registry::find_attribute(&package.attribute).is_some() {
        row.append(&label("Installed", &["dim-label", "caption"]));
    }
    row.append(&dim_image("go-next-symbolic"));
    gtk::ListBoxRow::builder()
        .child(&row)
        .activatable(true)
        .selectable(false)
        .css_classes(["app-row"])
        .build()
}

fn choose(window: &Window, package: &CatalogPackage) {
    let app = registry::find_attribute(&package.attribute);
    match app.and_then(|app| find_status(window, &app)) {
        Some(status) => open_app(window, status),
        None => open_package(window, package),
    }
}
