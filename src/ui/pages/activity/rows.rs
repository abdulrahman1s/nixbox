//! The lists below the chart.

use std::collections::BTreeMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::view::ActivityView;
use crate::config::registry;
use crate::recorder::names::{display_name, find_desktop_entry};
use crate::structures::{Access, Metric, Totals, find_access_kind, rank};
use crate::ui::dialogs::activity::show_app;
use crate::ui::widgets::label;
use crate::utils::{format_duration, format_moment};

/// Permission uses in sight; the others are behind a row.
const USES: usize = 6;

fn listing() -> gtk::ListBox {
    gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build()
}

fn section(title: &str, inside: &impl IsA<gtk::Widget>) -> gtk::Box {
    let found = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let title = label(title, &["heading"]);
    title.set_margin_start(4);
    found.append(&title);
    found.append(inside);
    found
}

fn picture(app: &str) -> gtk::Image {
    let image = gtk::Image::builder().pixel_size(32).build();
    let theme = gtk::IconTheme::for_display(&WidgetExt::display(&image));
    match registry::find_by_id(app)
        .and_then(|found| found.icon.clone())
        .filter(|icon| theme.has_icon(icon))
    {
        Some(icon) => image.set_icon_name(Some(&icon)),
        None => match find_desktop_entry(app).and_then(|entry| entry.icon()) {
            Some(icon) => image.set_from_gicon(&icon),
            None => image.set_icon_name(Some("application-x-executable-symbolic")),
        },
    }
    image
}

impl ActivityView {
    pub fn apps(self: &Rc<Self>, totals: &BTreeMap<String, Totals>, metric: Metric) {
        let found = rank(totals, metric);
        let Some(most) = found.first().map(|(_, value)| *value) else {
            return;
        };
        let rows = listing();
        for (entry, value) in found {
            let text = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(6)
                .valign(gtk::Align::Center)
                .hexpand(true)
                .build();
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let name = label(&display_name(&entry.app), &[]);
            name.set_hexpand(true);
            line.append(&name);
            line.append(&label(
                &metric.format(Some(value)),
                &["dim-label", "numeric"],
            ));
            text.append(&line);
            text.append(
                &gtk::ProgressBar::builder()
                    .fraction(value / most)
                    .accessible_role(gtk::AccessibleRole::Presentation)
                    .build(),
            );
            let inside = gtk::Box::builder()
                .spacing(12)
                .margin_top(10)
                .margin_bottom(10)
                .margin_start(12)
                .margin_end(12)
                .build();
            inside.append(&picture(&entry.app));
            inside.append(&text);
            inside.append(
                &gtk::Image::builder()
                    .icon_name("go-next-symbolic")
                    .css_classes(["dim-label"])
                    .build(),
            );
            let row = gtk::ListBoxRow::builder().child(&inside).build();
            row.update_property(&[gtk::accessible::Property::Label(&format!(
                "{}, {}",
                name.label(),
                metric.format(Some(value))
            ))]);
            let app = entry.app.clone();
            row.connect_activate(move |row| show_app(row, &app));
            rows.append(&row);
        }
        rows.connect_row_activated(|_, row| {
            row.emit_activate();
        });
        self.content.append(&section("Apps", &rows));
    }

    pub fn facts(&self, entry: Option<&Totals>) {
        let Some(entry) = entry else { return };
        let rows = listing();
        let fact = |title: &str, text: String| {
            let row = adw::ActionRow::builder().title(title).build();
            row.add_suffix(&label(&text, &["dim-label", "numeric"]));
            rows.append(&row);
        };
        let used = &entry.used;
        for metric in Metric::ALL {
            fact(metric.title(), metric.format(entry.value(metric)));
        }
        if let Some(open) = used.open {
            fact("Open", format_duration(open));
        }
        if let Some(opened) = used.opened {
            fact(
                "Started",
                if opened == 1.0 {
                    "once".into()
                } else {
                    format!("{opened:.0} times")
                },
            );
        }
        if used.peak.is_some() {
            fact("Most memory at once", Metric::Memory.format(used.peak));
        }
        self.content.append(&section("In this time", &rows));
    }

    pub fn uses(&self, uses: &[Access], now: f64) {
        if uses.is_empty() {
            return;
        }
        let rows = listing();
        let row = |one: &Access| {
            let when = if now - one.end < 30.0 {
                "now".into()
            } else {
                format_moment(one.start, now)
            };
            let long = if one.end - one.start < 1.0 {
                "for a moment".into()
            } else {
                format!("for {}", format_duration(one.end - one.start))
            };
            let who = if self.app.is_some() {
                String::new()
            } else {
                format!("{} · ", display_name(&one.app))
            };
            let title =
                find_access_kind(&one.kind).map_or(one.kind.as_str(), |access| access.title);
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(glib::markup_escape_text(&format!("{who}{when}, {long}")))
                .build();
            row.add_prefix(&gtk::Image::from_icon_name(match one.kind.as_str() {
                "camera" => "camera-web-symbolic",
                "microphone" => "audio-input-microphone-symbolic",
                "screen" => "video-display-symbolic",
                "controller" => "input-gaming-symbolic",
                "usb" => "drive-removable-media-symbolic",
                _ => "security-medium-symbolic",
            }));
            row
        };
        for one in uses.iter().take(USES) {
            rows.append(&row(one));
        }
        if uses.len() > USES {
            let more = adw::ExpanderRow::builder().title("Earlier").build();
            for one in &uses[USES..] {
                more.add_row(&row(one));
            }
            rows.append(&more);
        }
        self.content.append(&section("Permissions used", &rows));
    }
}
