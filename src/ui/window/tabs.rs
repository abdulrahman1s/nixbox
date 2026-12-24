//! The tabs, and what keeps the computer in order behind the last one.

use std::any::Any;
use std::cell::OnceCell;
use std::rc::Rc;

use adw::prelude::*;

use super::Window;
use super::list::AppsPage;
use crate::ui::pages::Page;
use crate::ui::pages::activity::ActivityPage;

const MAINTENANCE: &str = "maintenance";

pub(super) struct Tabs {
    pub(super) views: adw::ViewStack,
    upkeep: adw::ViewStack,
    all: OnceCell<Vec<Tab>>,
}

struct Tab {
    name: &'static str,
    page: Rc<dyn Page>,
    view: adw::ViewStackPage,
}

fn view_stack() -> adw::ViewStack {
    // A tall page must not force its height on the others in a small tile.
    adw::ViewStack::builder()
        .vhomogeneous(false)
        .hhomogeneous(false)
        .vexpand(true)
        .build()
}

fn add(
    stack: &adw::ViewStack,
    name: &'static str,
    title: &str,
    icon: &str,
    page: impl Page,
) -> Tab {
    Tab {
        name,
        view: stack.add_titled_with_icon(&page.widget(), Some(name), title, icon),
        page: Rc::new(page),
    }
}

impl Tabs {
    pub(super) fn new() -> Self {
        Self {
            views: view_stack(),
            upkeep: view_stack(),
            all: OnceCell::new(),
        }
    }

    fn all(&self) -> &[Tab] {
        self.all.get().map_or(&[], Vec::as_slice)
    }

    pub(super) fn pages(&self) -> impl Iterator<Item = &Rc<dyn Page>> {
        self.all().iter().map(|tab| &tab.page)
    }

    fn is_upkeep(&self, tab: &Tab) -> bool {
        self.upkeep.child_by_name(tab.name).is_some()
    }

    fn visible(&self) -> Option<&Tab> {
        let name = match self.views.visible_child_name()? {
            name if name == MAINTENANCE => self.upkeep.visible_child_name()?,
            name => name,
        };
        self.all().iter().find(|tab| name == tab.name)
    }

    /// The upkeep pages, with a switcher above them.
    fn maintenance(&self) -> gtk::Box {
        let kinds = adw::InlineViewSwitcher::builder()
            .stack(&self.upkeep)
            .display_mode(adw::InlineViewSwitcherDisplayMode::Labels)
            .halign(gtk::Align::Center)
            .build();
        let bar = gtk::ScrolledWindow::builder()
            .child(&kinds)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .margin_top(12)
            .margin_bottom(4)
            .margin_start(12)
            .margin_end(12)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&bar);
        content.append(&self.upkeep);
        content
    }

    pub(super) fn set_badge(&self, name: &str, number: usize) {
        if let Some(tab) = self.all().iter().find(|tab| tab.name == name) {
            tab.view.set_badge_number(number as u32);
        }
    }
}

impl Window {
    #[rustfmt::skip]
    pub(super) fn fill_tabs(&self) {
        let tabs = &self.0.tabs;
        let (views, upkeep) = (&tabs.views, &tabs.upkeep);
        let all = vec![
            add(views, "apps", "Apps", "view-grid-symbolic", AppsPage(self.clone())),
            add(views, "activity", "Activity", "nixbox-power-profile-performance-symbolic", ActivityPage::new()),
        ];
        let _ = upkeep;
        views.add_titled_with_icon(&tabs.maintenance(), Some(MAINTENANCE), "Maintenance", "applications-system-symbolic");
        let _ = tabs.all.set(all);

        views.set_visible_child_name("apps");
        for stack in [views, upkeep] {
            let to = self.clone();
            stack.connect_visible_child_notify(move |_| {
                if let Some(tab) = to.0.tabs.visible() {
                    tab.page.open();
                }
            });
        }
    }

    /// The page of this type; None while the window is being made, or when
    /// this computer has no such page.
    pub fn page<T: Page>(&self) -> Option<&T> {
        self.0.tabs.all().iter().find_map(|tab| {
            let page: &dyn Any = tab.page.as_ref();
            page.downcast_ref()
        })
    }

    /// `apps`, `discover`, `permissions`, `activity`, `system`, `security`, `sizes`,
    /// `generations` or `clean`.
    pub fn show_page(&self, name: &str) {
        let tabs = &self.0.tabs;
        let Some(tab) = tabs.all().iter().find(|tab| tab.name == name) else {
            log::warn!("There is no page {name}");
            return;
        };
        if tabs.is_upkeep(tab) {
            tabs.upkeep.set_visible_child_name(name);
            tabs.views.set_visible_child_name(MAINTENANCE);
        } else {
            tabs.views.set_visible_child_name(name);
        }
    }

    /// Read a page again, unless its next visit does that anyway.
    pub fn reload_page(&self, name: &str) {
        let tabs = &self.0.tabs;
        let shown = tabs.visible().is_some_and(|tab| tab.name == name);
        if let Some(tab) = tabs.all().iter().find(|tab| tab.name == name)
            && (shown || tab.page.loaded())
        {
            tab.page.refresh();
        }
    }

    pub(super) fn prepare_pages(&self) {
        let tabs = &self.0.tabs;
        for tab in tabs.all().iter().filter(|tab| tabs.is_upkeep(tab)) {
            if !tab.page.loaded() && !self.busy() {
                tab.page.open();
            }
        }
    }

    pub(super) fn refresh(&self) {
        if let Some(tab) = self.0.tabs.visible().filter(|_| !self.busy()) {
            tab.page.refresh();
        }
    }

    pub(super) fn set_narrow(&self, narrow: bool) {
        self.0.narrow.set(narrow);
        for page in self.0.tabs.pages() {
            page.set_narrow(narrow);
        }
    }

    /// The updates of apps or of the system were read again: bring the
    /// security page and its dot up to date.
    pub fn security_news(&self) {
        let tabs = &self.0.tabs;
        let mut urgent = false;
        for tab in tabs.all().iter().filter(|tab| tabs.is_upkeep(tab)) {
            tab.page.updates_changed();
            let needed = tab.page.needs_attention();
            tab.view.set_needs_attention(needed);
            urgent |= needed;
        }
        if let Some(child) = tabs.views.child_by_name(MAINTENANCE) {
            tabs.views.page(&child).set_needs_attention(urgent);
        }
    }

    /// An app was added or removed.
    pub fn changed_apps(&self) {
        let tabs = &self.0.tabs;
        let shown = tabs.visible().map(|tab| tab.name);
        for tab in tabs.all() {
            tab.page.apps_changed(shown == Some(tab.name));
        }
        self.check();
    }

    /// `NIXBOX_PAGE` names the page to start with, for pictures of the window.
    pub(super) fn open_first_page(&self) {
        if let Ok(name) = std::env::var("NIXBOX_PAGE")
            && !name.is_empty()
        {
            self.show_page(&name);
        }
    }
}
