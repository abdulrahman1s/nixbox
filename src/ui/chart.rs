//! A bar for every hour or day of one measure.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{cairo, pango};

use crate::structures::{Metric, Slot};
use crate::utils::HOUR;
use crate::utils::format_time;

const HEIGHT: i32 = 190;
const TOP: f64 = 12.0;
const BOTTOM: f64 = 24.0;
/// For the numbers beside the lines.
const SIDE: f64 = 62.0;
const ROUND: f64 = 4.0;

struct Shown {
    metric: Metric,
    slots: Vec<Slot>,
}

impl Shown {
    fn hourly(&self) -> bool {
        self.slots
            .first()
            .is_some_and(|slot| slot.end - slot.start <= HOUR as f64)
    }

    /// The value of the upper line, twice that of the lower one.
    fn top(&self) -> f64 {
        let most = self
            .slots
            .iter()
            .filter_map(|slot| slot.value)
            .fold(0.0, f64::max);
        round_up(most, self.metric.is_time())
    }

    fn name(&self, slot: &Slot) -> String {
        if self.hourly() {
            format!(
                "{} – {}",
                format_time(slot.start, "%H:%M"),
                format_time(slot.end, "%H:%M")
            )
        } else {
            format_time(slot.start, "%A, %-d %B")
        }
    }

    /// What stands below a bar, "" for most when there are many.
    fn mark(&self, place: usize) -> String {
        let start = self.slots[place].start;
        let days = self.slots.len();
        if self.hourly() {
            if place.is_multiple_of(6) {
                format_time(start, "%H:%M")
            } else {
                String::new()
            }
        } else if days <= 7 {
            format_time(start, "%a")
        } else if (days - 1 - place).is_multiple_of(7) {
            format_time(start, "%-d %b")
        } else {
            String::new()
        }
    }
}

/// The next number that also reads well when halved.
fn round_up(most: f64, time: bool) -> f64 {
    const TIMES: [f64; 13] = [
        2.0, 10.0, 20.0, 60.0, 120.0, 600.0, 1200.0, 3600.0, 7200.0, 14400.0, 28800.0, 43200.0,
        86400.0,
    ];
    if most <= 0.0 {
        return if time { 3600.0 } else { 1e6 };
    }
    if time && most <= 86400.0 {
        return TIMES
            .into_iter()
            .find(|step| *step >= most)
            .unwrap_or(86400.0);
    }
    let unit = if time { 86400.0 } else { 1.0 };
    let base = 10f64.powf((most / unit).log10().floor()) * unit;
    [1.0, 2.0, 4.0, 6.0, 8.0, 10.0]
        .into_iter()
        .map(|step| step * base)
        .find(|step| *step >= most)
        .unwrap_or(10.0 * base)
}

fn slot_width(width: f64, count: usize) -> f64 {
    (width - SIDE).max(1.0) / count.max(1) as f64
}

fn slot_at(x: f64, width: f64, count: usize) -> Option<usize> {
    let place = (x / slot_width(width, count)).floor();
    (place >= 0.0 && (place as usize) < count).then_some(place as usize)
}

/// Draws text with its middle at `y`; `align` is 0 for a left edge at `x`, 0.5 for the middle.
fn write(area: &gtk::DrawingArea, to: &cairo::Context, text: &str, x: f64, y: f64, align: f64) {
    let layout = area.create_pango_layout(Some(text));
    let small = pango::AttrList::new();
    small.insert(pango::AttrFloat::new_scale(0.82));
    layout.set_attributes(Some(&small));
    let (width, height) = layout.pixel_size();
    to.move_to(x - f64::from(width) * align, y - f64::from(height) / 2.0);
    pangocairo::functions::show_layout(to, &layout);
}

fn draw(
    area: &gtk::DrawingArea,
    to: &cairo::Context,
    width: f64,
    height: f64,
    shown: &Shown,
    over: Option<usize>,
) -> Result<(), cairo::Error> {
    let (text, accent) = (
        area.color(),
        adw::StyleManager::default().accent_color_rgba(),
    );
    let ink = |strength: f32| {
        to.set_source_rgba(
            text.red().into(),
            text.green().into(),
            text.blue().into(),
            strength.into(),
        )
    };
    let (top, floor, right) = (shown.top(), height - BOTTOM, width - SIDE);
    let y = |value: f64| floor - (floor - TOP) * value / top;
    to.set_line_width(1.0);
    for value in [top, top / 2.0, 0.0] {
        ink(if value == 0.0 { 0.25 } else { 0.1 });
        let line = y(value).floor() + 0.5;
        to.move_to(0.0, line);
        to.line_to(right, line);
        to.stroke()?;
        if value > 0.0 {
            ink(0.6);
            write(
                area,
                to,
                &shown.metric.format(Some(value)),
                right + 8.0,
                line,
                0.0,
            );
        }
    }
    let step = slot_width(width, shown.slots.len());
    let bar = (step - 2.0).clamp(1.0, 28.0);
    for (place, slot) in shown.slots.iter().enumerate() {
        let middle = step * (place as f64 + 0.5);
        if let Some(value) = slot.value.filter(|value| *value > 0.0) {
            let high = (floor - y(value)).max(2.0);
            let (left, upper, round) = (
                middle - bar / 2.0,
                floor - high,
                ROUND.min(bar / 2.0).min(high),
            );
            let strength = if over.is_none_or(|over| over == place) {
                1.0
            } else {
                0.45
            };
            to.set_source_rgba(
                accent.red().into(),
                accent.green().into(),
                accent.blue().into(),
                strength,
            );
            to.move_to(left, floor);
            to.arc(
                left + round,
                upper + round,
                round,
                std::f64::consts::PI,
                1.5 * std::f64::consts::PI,
            );
            to.arc(
                left + bar - round,
                upper + round,
                round,
                1.5 * std::f64::consts::PI,
                0.0,
            );
            to.line_to(left + bar, floor);
            to.fill()?;
        }
        let mark = shown.mark(place);
        if !mark.is_empty() {
            ink(0.6);
            // The first of the hours would be cut off.
            if place == 0 && shown.hourly() {
                write(area, to, &mark, 0.0, height - BOTTOM / 2.0, 0.0)
            } else {
                write(area, to, &mark, middle, height - BOTTOM / 2.0, 0.5)
            }
        }
    }
    Ok(())
}

/// `title` says what is shown to those who cannot see it.
pub fn chart(title: &str, metric: Metric, slots: Vec<Slot>) -> gtk::DrawingArea {
    let total = slots.iter().filter(|slot| slot.value.is_some()).count();
    let area = gtk::DrawingArea::builder()
        .height_request(HEIGHT)
        .hexpand(true)
        .has_tooltip(true)
        .accessible_role(gtk::AccessibleRole::Img)
        .build();
    area.update_property(&[gtk::accessible::Property::Label(&format!(
        "{title}, {total} bars. The list below has the numbers."
    ))]);
    let shown = Rc::new(Shown { metric, slots });
    let over = Rc::new(RefCell::new(None));

    area.set_draw_func({
        let (shown, over) = (shown.clone(), over.clone());
        move |area, to, width, height| {
            // An error is one of memory, and the next drawing tries again.
            let _ = draw(
                area,
                to,
                width.into(),
                height.into(),
                &shown,
                *over.borrow(),
            );
        }
    });
    area.connect_query_tooltip({
        let shown = shown.clone();
        move |area, x, _y, _keyboard, tip| {
            let Some(place) = slot_at(x.into(), area.width().into(), shown.slots.len()) else {
                return false;
            };
            let slot = &shown.slots[place];
            tip.set_text(Some(&format!(
                "{}\n{}",
                shown.name(slot),
                slot.value.map_or("Nothing recorded".into(), |value| shown
                    .metric
                    .format(Some(value)))
            )));
            let step = slot_width(area.width().into(), shown.slots.len());
            tip.set_tip_area(&gtk::gdk::Rectangle::new(
                (step * place as f64) as i32,
                0,
                step.ceil() as i32,
                area.height(),
            ));
            true
        }
    });
    let pointer = gtk::EventControllerMotion::new();
    pointer.connect_motion({
        let (area, over) = (area.downgrade(), over.clone());
        move |_, x, _| {
            let Some(area) = area.upgrade() else { return };
            let now = slot_at(x, area.width().into(), shown.slots.len());
            if over.replace(now) != now {
                area.queue_draw();
            }
        }
    });
    pointer.connect_leave({
        let area = area.downgrade();
        move |_| {
            over.replace(None);
            if let Some(area) = area.upgrade() {
                area.queue_draw();
            }
        }
    });
    area.add_controller(pointer);
    area
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_have_round_numbers() {
        assert_eq!(
            [0.0, 50.0, 3601.0, 90000.0].map(|most| round_up(most, true)),
            [3600.0, 60.0, 7200.0, 172800.0]
        );
        assert_eq!(
            [0.0, 1e6, 3.1e6, 9.5e9].map(|most| round_up(most, false)),
            [1e6, 1e6, 4e6, 1e10]
        );
    }

    #[test]
    fn bars_under_the_pointer() {
        assert_eq!(
            [-1.0, 0.0, 99.0, 100.0, 699.0, 701.0].map(|x| slot_at(x, 700.0 + SIDE, 7)),
            [None, Some(0), Some(0), Some(1), Some(6), None]
        );
    }
}
