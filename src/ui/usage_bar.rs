//! What an update uses, shown while one runs.

use std::cell::{Cell, RefCell};

use adw::prelude::*;

use crate::config::choices::processors;
use crate::structures::Load;
use crate::ui::{label, set_spoken};
use crate::utils::{Monitor, human_size, human_size_or};

pub struct UsageBar {
    pub root: gtk::Revealer,
    processor: Meter,
    memory: Meter,
    monitor: RefCell<Option<Monitor>>,
    cores: Cell<Option<f64>>,
}

struct Meter {
    bar: gtk::LevelBar,
    text: gtk::Label,
}

impl Meter {
    fn new(grid: &gtk::Grid, row: i32, name: &str) -> Self {
        let bar = gtk::LevelBar::builder()
            .min_value(0.0)
            .max_value(1.0)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        set_spoken(&bar, &format!("{name} use of the computer"));
        let text = label("", &["caption", "numbers"]);
        grid.attach(&label(name, &["caption", "dim-label"]), 0, row, 1, 1);
        grid.attach(&bar, 1, row, 1, 1);
        grid.attach(&text, 2, row, 1, 1);
        Self { bar, text }
    }

    fn show(&self, value: f64, text: &str) {
        self.bar.set_value(value.clamp(0.0, 1.0));
        self.text.set_label(text);
    }
}

fn describe(now: &Load, processors: u64) -> [String; 2] {
    [
        format!(
            "{:.0}% · update {:.1} of {processors} cores",
            now.cpu * 100.0,
            now.build_cores
        ),
        format!(
            "{} of {} · update {}",
            human_size(now.memory),
            human_size(now.memory_total),
            human_size_or(now.build_memory, "0 MB")
        ),
    ]
}

impl UsageBar {
    pub fn new() -> Self {
        let grid = gtk::Grid::builder()
            .column_spacing(12)
            .row_spacing(6)
            .margin_top(10)
            .margin_bottom(10)
            .margin_start(18)
            .margin_end(18)
            .build();
        Self {
            processor: Meter::new(&grid, 0, "Processor"),
            memory: Meter::new(&grid, 1, "Memory"),
            root: gtk::Revealer::builder()
                .child(&grid)
                .transition_type(gtk::RevealerTransitionType::SlideUp)
                .build(),
            monitor: RefCell::default(),
            cores: Cell::default(),
        }
    }

    pub fn start(&self) {
        self.cores.set(None);
        self.monitor.replace(Some(Monitor::default()));
    }

    /// Every second.
    pub fn update(&self) {
        let Some(now) = self.monitor.borrow_mut().as_mut().map(Monitor::read) else {
            return;
        };
        self.cores.set(Some(now.build_cores));
        let [processor, memory] = describe(&now, processors());
        self.processor.show(now.cpu, &processor);
        let share = now.memory as f64 / now.memory_total.max(1) as f64;
        self.memory.show(share, &memory);
        self.root.set_reveal_child(true);
    }

    pub fn stop(&self) {
        self.monitor.take();
        self.root.set_reveal_child(false);
    }

    /// `3.2 cores`, "" while that is not known.
    pub fn cores(&self) -> String {
        self.cores
            .get()
            .map_or(String::new(), |cores| format!("{cores:.1} cores"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        let now = Load {
            build_cores: 3.21,
            build_memory: 0,
            cpu: 0.456,
            memory: 8_000_000_000,
            memory_total: 32_000_000_000,
        };
        assert_eq!(
            describe(&now, 16),
            [
                "46% · update 3.2 of 16 cores",
                "8.0 GB of 32.0 GB · update 0 MB"
            ]
        );
    }
}
