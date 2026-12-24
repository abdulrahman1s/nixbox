//! How a square looks.

use std::f64::consts::TAU;

use gtk::gdk::RGBA;
use gtk::prelude::*;
use gtk::{graphene, gsk};

use crate::ui::pages::colors::color;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Look {
    #[default]
    Waiting,
    Working,
    Built,
    /// The larger the package, the greener.
    Downloaded(usize),
}

impl Look {
    /// None for a faint one in the colour of the text.
    pub fn color(self, dark: bool) -> Option<RGBA> {
        let name = match (self, dark) {
            (Self::Waiting, _) => return None,
            (Self::Working, true) => "#338ced",
            (Self::Working, false) => "#257de0",
            (Self::Built, true) => "#9887ef",
            (Self::Built, false) => "#6a4ce2",
            (Self::Downloaded(shade), true) => {
                ["#0e4429", "#006d32", "#26a641", "#39d353"][shade.min(3)]
            }
            (Self::Downloaded(shade), false) => {
                ["#9be9a8", "#40c463", "#30a14e", "#216e39"][shade.min(3)]
            }
        };
        Some(color(name))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Square {
    pub x: f64,
    pub y: f64,
    pub side: f64,
}

impl Square {
    pub fn grown(self, by: f64) -> Self {
        Self {
            x: self.x - by,
            y: self.y - by,
            side: self.side + 2.0 * by,
        }
    }

    pub fn area(self) -> graphene::Rect {
        let side = self.side as f32;
        graphene::Rect::new(self.x as f32, self.y as f32, side, side)
    }

    fn shape(self, roundness: f64) -> gsk::RoundedRect {
        gsk::RoundedRect::from_rect(self.area(), (self.side * roundness) as f32)
    }

    pub fn fill(self, snapshot: &gtk::Snapshot, color: &RGBA) {
        snapshot.push_rounded_clip(&self.shape(0.22));
        snapshot.append_color(color, &self.area());
        snapshot.pop();
    }

    /// The one under the pointer.
    pub fn ring(self, snapshot: &gtk::Snapshot, color: &RGBA) {
        let radius = self.side * 0.3;
        let around = self.grown(1.5);
        let shape = around.shape(radius / around.side);
        snapshot.append_border(&shape, &[1.5; 4], &[*color; 4]);
    }

    /// Liquid up to `level` (0 to 1) in a glass, with waves on top.
    pub fn glass(self, snapshot: &gtk::Snapshot, level: f64, phase: f64, color: &RGBA) {
        const STEPS: u32 = 8;
        let (shape, bottom) = (self.shape(0.22), self.y + self.side);
        snapshot.push_rounded_clip(&shape);
        snapshot.append_color(&color.with_alpha(0.15), &self.area());
        if level > 0.0 {
            // The first drops and the last bit of room stay visible.
            let top = self.y + self.side * (1.0 - level.clamp(0.12, 0.94));
            let path = gsk::PathBuilder::new();
            path.move_to(self.x as f32, bottom as f32);
            for step in 0..=STEPS {
                let along = f64::from(step) / f64::from(STEPS);
                let wave = self.side * 0.05 * (phase + along * TAU).sin();
                path.line_to((self.x + self.side * along) as f32, (top + wave) as f32);
            }
            path.line_to((self.x + self.side) as f32, bottom as f32);
            path.close();
            snapshot.append_fill(&path.to_path(), gsk::FillRule::Winding, color);
        }
        snapshot.pop();
        let wall = (self.side * 0.1).min(1.0) as f32;
        snapshot.append_border(&shape, &[wall; 4], &[color.with_alpha(0.75); 4]);
    }
}
