use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::config::SETTINGS;
use crate::config::paths::state_path;
use crate::database::ActivityDatabase;
use crate::structures::Metric;
use crate::ui::chart::chart;
use crate::ui::widgets::{clear, paragraph};
use crate::utils::{format_time, midnight, now};

/// The days back, its name, and the same in a sentence.
const RANGES: [(i32, &str, &str); 3] = [
    (1, "Today", "today"),
    (7, "7 Days", "in 7 days"),
    (30, "30 Days", "in 30 days"),
];
/// Permission uses that are read at most.
const MORE_USES: u32 = 60;

/// What all apps used, or one of them.
pub struct ActivityView {
    pub root: gtk::Box,
    pub content: gtk::Box,
    pub app: Option<String>,
    days: Cell<i32>,
    metric: Cell<Metric>,
}

impl ActivityView {
    pub fn new(app: Option<String>) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
        let page = Rc::new(ActivityView {
            root,
            content,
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
        clear(&self.content);
        // Without a history there is nothing to choose.
        let controls = self.content.prev_sibling();
        let shown = ActivityDatabase::connect_readonly(&state_path())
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
                    if let Err(error) = ActivityDatabase::connect(&state_path())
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
