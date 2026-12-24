use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;

use crate::structures::{Grants, Permission, PermissionKind, all_permissions};
use crate::ui::dialogs::new_list;
use crate::ui::label;

/// Why a switch is suggested to change.
pub type Reasons = HashMap<(PermissionKind, String), String>;

/// A switch for everything an app can be allowed; those that matter to privacy
/// are in sight, the others behind a row.
pub struct AccessRows {
    pub root: gtk::Box,
    /// As the app has them now.
    grants: Grants,
    switches: Vec<(Permission, adw::SwitchRow)>,
}

fn new_switch(permission: &Permission, active: bool, why: Option<&String>) -> adw::SwitchRow {
    let suggested = why.map(|why| format!("Suggested: {why}"));
    let row = adw::SwitchRow::builder()
        .use_markup(false)
        .active(active)
        .build();
    row.set_title(&permission.title);
    row.set_subtitle(suggested.as_ref().unwrap_or(&permission.text));
    let icon = gtk::Image::from_icon_name(permission.icon);
    if why.is_some() {
        icon.add_css_class("accent");
    }
    row.add_prefix(&icon);
    row
}

impl AccessRows {
    /// `button` goes beside the title.
    pub fn new(
        grants: Grants,
        reasons: &Reasons,
        button: Option<&gtk::Button>,
        on_change: impl Fn() + 'static,
    ) -> Self {
        let title = gtk::Box::builder().spacing(8).build();
        let heading = label("Permissions", &["heading"]);
        heading.set_margin_start(4);
        heading.set_hexpand(true);
        title.append(&heading);
        if let Some(button) = button {
            title.append(button);
        }

        let (list, on_change) = (new_list(), Rc::new(on_change));
        let more = adw::ExpanderRow::builder()
            .title("More")
            .subtitle("Windows, graphics, notifications and the like")
            .build();
        let mut switches = Vec::new();
        for permission in all_permissions(&grants) {
            let why = reasons.get(&(permission.kind, permission.name.clone()));
            let row = new_switch(&permission, grants.has(&permission), why);
            let on_change = on_change.clone();
            row.connect_active_notify(move |_| on_change());
            if permission.is_sensitive() {
                list.append(&row);
            } else {
                more.add_row(&row);
                if why.is_some() {
                    more.set_expanded(true);
                }
            }
            switches.push((permission, row));
        }
        list.append(&more);

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .build();
        root.append(&title);
        root.append(&list);
        Self {
            root,
            grants,
            switches,
        }
    }

    /// Set the switches.
    pub fn apply(&self, grants: &Grants) {
        for (permission, row) in &self.switches {
            row.set_active(grants.has(permission));
        }
    }

    /// The permissions as the switches have them, in the order they were.
    pub fn chosen(&self) -> Grants {
        let mut chosen = self.grants.clone();
        for (permission, row) in &self.switches {
            chosen.set(permission, row.is_active());
        }
        chosen
    }

    pub fn is_changed(&self) -> bool {
        self.chosen() != self.grants
    }
}
