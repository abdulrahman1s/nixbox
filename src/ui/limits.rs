//! The button with the download and processor limits.

use std::rc::Rc;

use adw::prelude::*;

use crate::config::choices::processors;
use crate::ui::{label, set_spoken};
use crate::utils::plural;

const MEGABYTE: f64 = 1e6;

pub struct Limits {
    pub button: gtk::MenuButton,
    speed: Limit,
    cores: Limit,
}

/// A switch, and the number it turns on.
struct Limit {
    switch: gtk::Switch,
    value: gtk::SpinButton,
}

impl Limit {
    fn new(title: &str, unit: &str, value: gtk::SpinButton, active: bool) -> Self {
        let switch = gtk::Switch::builder()
            .active(active)
            .valign(gtk::Align::Center)
            .halign(gtk::Align::End)
            .build();
        value.set_sensitive(active);
        set_spoken(&value, &format!("{title}, {unit}"));
        switch
            .bind_property("active", &value, "sensitive")
            .sync_create()
            .build();
        Self { switch, value }
    }

    fn attach(&self, grid: &gtk::Grid, row: i32, title: &str, unit: &str) {
        let name = label(title, &["app-name"]);
        name.set_hexpand(true);
        name.set_mnemonic_widget(Some(&self.switch));
        grid.attach(&name, 0, row, 1, 1);
        grid.attach(&self.switch, 1, row, 1, 1);
        grid.attach(&label(unit, &["dim-label"]), 0, row + 1, 1, 1);
        grid.attach(&self.value, 1, row + 1, 1, 1);
    }

    fn now(&self) -> f64 {
        if self.switch.is_active() {
            self.value.value()
        } else {
            0.0
        }
    }
}

/// `Max 2.0 MB/s, 4 cores`
fn describe(limit: u64, cores: u64) -> String {
    let speed = (limit > 0).then(|| format!("{:.1} MB/s", limit as f64 / MEGABYTE));
    let cores = (cores > 0).then(|| format!("{cores} core{}", plural(cores as usize)));
    let parts: Vec<String> = speed.into_iter().chain(cores).collect();
    if parts.is_empty() {
        "No limits".into()
    } else {
        format!("Max {}", parts.join(", "))
    }
}

impl Limits {
    pub fn new(limit: u64, cores: u64) -> Self {
        let available = processors();
        let grid = gtk::Grid::builder()
            .row_spacing(10)
            .column_spacing(18)
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(8)
            .margin_end(8)
            .build();
        let spin = |lowest, highest: f64, step, digits, value| {
            let button = gtk::SpinButton::with_range(lowest, highest.max(lowest + step), step);
            button.set_digits(digits);
            button.set_value(value);
            button
        };
        let megabytes = if limit > 0 {
            limit as f64 / MEGABYTE
        } else {
            2.0
        };
        let count = if cores > 0 {
            cores
        } else {
            (available / 2).max(1)
        };
        let (title, unit) = ("Limit download speed", "megabytes per second");
        let value = spin(0.1, 100.0, 0.5, 1, megabytes);
        let speed = Limit::new(title, unit, value, limit > 0);
        speed.attach(&grid, 0, title, unit);
        let (title, unit) = (
            "Limit processor use",
            &format!("of {available} core{}", plural(available as usize)),
        );
        let value = spin(1.0, available as f64, 1.0, 0, count as f64);
        let cores_limit = Limit::new(title, unit, value, cores > 0);
        cores_limit.attach(&grid, 2, title, unit);
        let button = gtk::MenuButton::builder()
            .tooltip_text("Download and processor limits")
            .popover(&gtk::Popover::builder().child(&grid).build())
            .label(describe(limit, cores))
            .build();
        Self {
            button,
            speed,
            cores: cores_limit,
        }
    }

    pub fn connect_changed(&self, on_change: impl Fn() + 'static) {
        let on_change = Rc::new(on_change);
        for limit in [&self.speed, &self.cores] {
            let changed = on_change.clone();
            limit.switch.connect_active_notify(move |_| changed());
            let changed = on_change.clone();
            limit.value.connect_value_changed(move |_| changed());
        }
    }

    /// Bytes a second and cores; 0 is no limit.
    pub fn now(&self) -> (u64, u64) {
        let limit = (self.speed.now() * MEGABYTE) as u64;
        let cores = (self.cores.now() as u64).min(processors());
        self.button.set_label(&describe(limit, cores));
        (limit, cores)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        assert_eq!(describe(0, 0), "No limits");
        assert_eq!(describe(2_500_000, 1), "Max 2.5 MB/s, 1 core");
        assert_eq!(describe(0, 6), "Max 6 cores");
    }
}
