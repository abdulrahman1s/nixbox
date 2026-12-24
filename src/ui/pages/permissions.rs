//! Permissions: which app may use what.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::glib::{self, clone};

use crate::changes::permissions::find_holders;
use crate::config::registry;
use crate::structures::{App, AppStatus, PermissionKind};
use crate::ui::dialogs::new_fact;
use crate::ui::pages::Page;
use crate::ui::pages::open::{find_status, open_app};
use crate::ui::pages::parts::{column, dim_image, listing, section};
use crate::ui::{Window, app_tile, clear, hero, label, page_box, scrolled};
use crate::utils::{join_some, plural};

/// None is for the apps without a sandbox.
type RowKey = Option<(PermissionKind, String)>;

struct Shown<'a> {
    key: RowKey,
    title: &'a str,
    text: &'a str,
    icon: &'a str,
}

#[derive(Clone)]
pub struct PermissionsPage(Rc<Inner>);

struct Inner {
    window: Window,
    root: gtk::Box,
    content: gtk::Box,
    /// Stay open when the page is built again.
    open_rows: RefCell<HashSet<RowKey>>,
}

impl PermissionsPage {
    pub fn new(window: &Window) -> Self {
        let (root, content) = (column(0), page_box());
        let port = scrolled(&content);
        port.set_vexpand(true);
        root.append(&port);
        Self(Rc::new(Inner {
            window: window.clone(),
            root,
            content,
            open_rows: RefCell::default(),
        }))
    }

    fn row(&self, shown: Shown, apps: &[Arc<App>]) -> adw::ExpanderRow {
        let Shown {
            key,
            title,
            text,
            icon,
        } = shown;
        let names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
        let row = adw::ExpanderRow::builder()
            .use_markup(false)
            .title(title)
            .subtitle(join_some(&names, 4))
            .expanded(self.0.open_rows.borrow().contains(&key))
            .build();
        row.set_tooltip_text(Some(text).filter(|text| !text.is_empty()));
        row.add_prefix(&gtk::Image::from_icon_name(icon));
        row.add_suffix(&label(&apps.len().to_string(), &["dim-label", "numbers"]));
        row.connect_expanded_notify(clone!(
            #[weak(rename_to = page)]
            self.0,
            move |row| {
                let mut open = page.open_rows.borrow_mut();
                if row.is_expanded() {
                    open.insert(key.clone());
                } else {
                    open.remove(&key);
                }
            }
        ));
        for app in apps {
            row.add_row(&self.app_row(app));
        }
        row
    }

    fn app_row(&self, app: &Arc<App>) -> adw::ActionRow {
        let row = new_fact(&app.name, &app.summary);
        row.set_activatable(true);
        row.add_prefix(&app_tile(
            app.icon.as_deref().unwrap_or_default(),
            !app.gui,
            false,
        ));
        row.add_suffix(&dim_image("go-next-symbolic"));
        let (window, app) = (self.0.window.clone(), app.clone());
        row.connect_activated(move |_| {
            let status = find_status(&window, &app)
                .unwrap_or_else(|| AppStatus::new(app.clone(), "not installed yet"));
            open_app(&window, status);
        });
        row
    }
}

impl Page for PermissionsPage {
    fn widget(&self) -> gtk::Widget {
        self.0.root.clone().upcast()
    }

    fn refresh(&self) {
        registry::register(self.0.window.repo());
        let (having, free) = find_holders();
        let confined: HashSet<&str> = having
            .iter()
            .flat_map(|(_, apps)| apps)
            .map(|app| app.id.as_str())
            .collect();
        let about = match confined.len() {
            0 => "No app runs in a sandbox.".into(),
            count => format!(
                "{count} app{} in a sandbox, each with only what is listed here.",
                plural(count)
            ),
        };

        let content = &self.0.content;
        clear(content);
        content.append(&hero("Permissions", &about, &[]));
        for (title, sensitive) in [("Your privacy", true), ("Everyday use", false)] {
            let rows: Vec<adw::ExpanderRow> = having
                .iter()
                .filter(|(one, _)| one.is_sensitive() == sensitive)
                .map(|(one, apps)| {
                    let shown = Shown {
                        key: Some((one.kind, one.name.clone())),
                        title: &one.title,
                        text: &one.text,
                        icon: one.icon,
                    };
                    self.row(shown, apps)
                })
                .collect();
            if !rows.is_empty() {
                content.append(&section(title, &listing(rows), None));
            }
        }
        if !free.is_empty() {
            let shown = Shown {
                key: None,
                title: "Can use everything",
                text: "Your files, the camera and the internet, like any program you start yourself",
                icon: "dialog-warning-symbolic",
            };
            let rows = listing([self.row(shown, &free)]);
            content.append(&section("Without a sandbox", &rows, None));
        }
    }

    fn apps_changed(&self, shown: bool) {
        if shown {
            self.refresh();
        }
    }
}
