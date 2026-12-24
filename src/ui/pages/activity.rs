//! What apps used: screen time, resources and permissions, over time.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{glib, pango};

use crate::config::SETTINGS;
use crate::config::registry;
use crate::database::ActivityDatabase;
use crate::recorder::names::{display_name, find_desktop_entry};
use crate::structures::*;
use crate::ui::chart::chart;
use crate::utils::*;
use crate::utils::{format_time, now};

const RANGES: [(i32, &str, &str); 3] = [
    (1, "Today", "today"),
    (7, "7 Days", "in 7 days"),
    (30, "30 Days", "in 30 days"),
];
/// Permission uses in sight, and behind a row.
const USES: usize = 6;
const MORE_USES: u32 = 60;

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .css_classes(classes.to_vec())
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .build()
}

fn paragraph(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .css_classes(classes.to_vec())
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .build()
}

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

/// The page for all apps, or the same about one of them.
pub struct ActivityPage {
    pub root: gtk::Box,
    content: gtk::Box,
    state: PathBuf,
    app: Option<String>,
    days: Cell<i32>,
    metric: Cell<Metric>,
}

impl ActivityPage {
    pub fn new(state: PathBuf, app: Option<String>) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
        let page = Rc::new(ActivityPage {
            root,
            content,
            state,
            app,
            days: Cell::new(1),
            metric: Cell::new(Metric::Screen),
        });

        let ranges = adw::ToggleGroup::builder()
            .valign(gtk::Align::Center)
            .build();
        for (days, title, _) in RANGES {
            ranges.add(
                adw::Toggle::builder()
                    .name(days.to_string())
                    .label(title)
                    .build(),
            );
        }
        ranges.connect_active_notify(glib::clone!(
            #[weak]
            page,
            move |ranges| {
                page.days
                    .set(RANGES[ranges.active() as usize % RANGES.len()].0);
                page.refresh();
            }
        ));
        let metrics = gtk::DropDown::from_strings(&Metric::ALL.map(Metric::title));
        metrics.set_valign(gtk::Align::Center);
        metrics.update_property(&[gtk::accessible::Property::Label("What to show")]);
        metrics.connect_selected_notify(glib::clone!(
            #[weak]
            page,
            move |metrics| {
                page.metric
                    .set(Metric::ALL[metrics.selected() as usize % Metric::ALL.len()]);
                page.refresh();
            }
        ));
        let controls = gtk::CenterBox::builder()
            .start_widget(&ranges)
            .end_widget(&metrics)
            .build();
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .margin_top(18)
            .margin_bottom(30)
            .margin_start(16)
            .margin_end(16)
            .build();
        column.append(&controls);
        column.append(&page.content);
        let clamp = adw::Clamp::builder()
            .child(&column)
            .maximum_size(640)
            .build();
        page.root.append(
            &gtk::ScrolledWindow::builder()
                .child(&clamp)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .hexpand(true)
                .build(),
        );
        page
    }

    pub fn refresh(self: &Rc<Self>) {
        while let Some(child) = self.content.first_child() {
            self.content.remove(&child);
        }
        // Without a history there is nothing to choose.
        let controls = self.content.prev_sibling();
        let shown = ActivityDatabase::connect_readonly(&self.state)
            .and_then(|history| history.map_or(Ok(false), |history| self.show(&history)));
        if let Some(controls) = controls {
            controls.set_visible(matches!(shown, Ok(true)));
        }
        match shown {
            Ok(true) => (),
            Err(error) => self.content.append(&adw::StatusPage::builder().icon_name("dialog-warning-symbolic").title("The history cannot be read").description(glib::markup_escape_text(&error.to_string())).build()),
            _ if SETTINGS.activity.is_some() => self.content.append(
                &adw::StatusPage::builder().icon_name("document-open-recent-symbolic").title("Nothing recorded yet").description("What your apps use shows up here a minute after they run.").build(),
            ),
            _ => self.content.append(
                &adw::StatusPage::builder()
                    .icon_name("document-open-recent-symbolic")
                    .title("Activity is off")
                    .description("Nixbox can keep a history of screen time, resources and used permissions. It stays on this computer.\n\nTo turn it on, add this to your NixOS configuration:\n<tt>programs.nixbox.activity.enable = true;</tt>")
                    .build(),
            ),
        }
    }

    /// Whether there was anything to show.
    fn show(self: &Rc<Self>, history: &ActivityDatabase) -> rusqlite::Result<bool> {
        let Some(began) = history.fetch_start()? else {
            return Ok(false);
        };
        let (now, days, metric, app) = (
            now(),
            self.days.get(),
            self.metric.get(),
            self.app.as_deref(),
        );
        let range = RANGES
            .iter()
            .find(|range| range.0 == days)
            .map_or("", |range| range.2);
        let since = midnight(now, 1 - days);
        let totals = history.fetch_totals(since)?;

        let slots = history.fetch_series(metric, days, app, now)?;
        let value = match app {
            Some(app) => totals.get(app).and_then(|entry| entry.value(metric)),
            None if metric == Metric::Memory => {
                let known: Vec<f64> = slots.iter().filter_map(|slot| slot.value).collect();
                (!known.is_empty()).then(|| known.iter().sum::<f64>() / known.len() as f64)
            }
            None => totals
                .values()
                .filter_map(|entry| entry.value(metric))
                .reduce(|one, other| one + other),
        };
        let head = gtk::Box::new(gtk::Orientation::Vertical, 4);
        head.set_margin_start(4);
        head.append(&paragraph(
            &value.map_or("Not measured".into(), |value| metric.format(Some(value))),
            &["hero-title", "numeric"],
        ));
        let when = if metric == Metric::Space {
            "now"
        } else {
            range
        };
        head.append(&paragraph(
            &format!("{}, {when}", metric.text()),
            &["dim-label"],
        ));
        self.content.append(&head);

        let card = gtk::Box::builder().css_classes(["card"]).build();
        let bars = chart(&format!("{} {range}", metric.title()), metric, slots);
        for set in [
            WidgetExt::set_margin_top,
            WidgetExt::set_margin_bottom,
            WidgetExt::set_margin_start,
        ] {
            set(&bars, 14);
        }
        card.append(&bars);
        self.content.append(&card);

        match app {
            None => self.apps(&totals, metric),
            Some(app) => self.facts(totals.get(app)),
        }
        self.uses(&history.fetch_accesses(app, since, MORE_USES)?, now);
        let mut note = format!(
            "Recorded since {}, on this computer only.",
            format_time(began, "%-d %B %Y")
        );
        if metric == Metric::Internet {
            note += " Internet use is known for apps in a sandbox of their own; other programs share the computer's connection and are left out.";
        }
        self.content
            .append(&paragraph(&note, &["dim-label", "caption"]));
        if app.is_none() {
            let delete = gtk::Button::builder()
                .label("Delete History…")
                .halign(gtk::Align::Start)
                .css_classes(["destructive-action"])
                .build();
            delete.connect_clicked(glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |_| page.ask_to_delete()
            ));
            self.content.append(&delete);
        }
        Ok(true)
    }

    fn apps(self: &Rc<Self>, totals: &std::collections::BTreeMap<String, Totals>, metric: Metric) {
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
            let (state, app) = (self.state.clone(), entry.app.clone());
            row.connect_activate(move |row| show_app(row, &state, &app));
            rows.append(&row);
        }
        rows.connect_row_activated(|_, row| {
            row.emit_activate();
        });
        self.content.append(&section("Apps", &rows));
    }

    fn facts(&self, entry: Option<&Totals>) {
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

    fn uses(&self, uses: &[Access], now: f64) {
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

    fn ask_to_delete(self: &Rc<Self>) {
        let question = adw::AlertDialog::new(
            Some("Delete the history?"),
            Some(
                "Everything recorded about your apps is deleted for good. Recording goes on; turn it off in your NixOS configuration.",
            ),
        );
        question.add_responses(&[("cancel", "Cancel"), ("delete", "Delete")]);
        question.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        question.set_close_response("cancel");
        question.connect_response(
            Some("delete"),
            glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |_, _| {
                    if let Err(error) = ActivityDatabase::connect(&page.state)
                        .and_then(|database| database.delete_all())
                    {
                        adw::AlertDialog::builder()
                            .heading("The history could not be deleted")
                            .body(error.to_string())
                            .build()
                            .present(Some(&page.root));
                    }
                    page.refresh();
                }
            ),
        );
        question.present(Some(&self.root));
    }
}

/// The history of one app, over the window that `parent` is in.
pub fn show_app(parent: &impl IsA<gtk::Widget>, state: &std::path::Path, app: &str) {
    let page = ActivityPage::new(state.into(), Some(app.into()));
    page.refresh();
    let view = adw::ToolbarView::builder().content(&page.root).build();
    view.add_top_bar(&adw::HeaderBar::new());
    let dialog = adw::Dialog::builder()
        .title(display_name(app))
        .content_width(580)
        .content_height(700)
        .child(&view)
        .build();
    // The dialog keeps its page.
    dialog.connect_closed(move |_| page.root.set_visible(false));
    dialog.present(Some(parent));
}
