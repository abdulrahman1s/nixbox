//! The board of a system update: one square for every package.
//!
//! They are in groups, the largest packages first and with the largest squares:
//! a hundred packages are most of a download, thousands are next to nothing. A
//! finished download is greener the larger the package; what was built here is
//! violet. A square at work is a small glass that fills up with what was
//! downloaded.

mod drawing;
mod imp;
mod legend;
mod pieces;
mod tip;

use std::collections::HashMap;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene};

use crate::structures::{Origin, PackageTask};
use crate::ui::pages::system::board::pieces::clock;

pub use legend::legend;

glib::wrapper! {
    /// There can be thousands of squares and only a few change at a time. The
    /// resting ones are kept as one drawing per row; only the ones at work and
    /// the ones just finished are drawn anew.
    pub struct Board(ObjectSubclass<imp::Board>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Board {
    pub fn new() -> Self {
        glib::Object::builder()
            .property("hexpand", true)
            .property("accessible-role", gtk::AccessibleRole::Img)
            .build()
    }

    /// To put on top of the page.
    pub fn tip(&self) -> &gtk::Box {
        &self.imp().tip.root
    }

    pub fn show(&self, tasks: Vec<PackageTask>) {
        self.imp().squares.replace(imp::Squares::new(tasks));
        self.imp().tip.hide();
        self.queue_resize();
    }

    /// How much of a package is there; all of it finishes it.
    pub fn update(&self, path: &str, fraction: f64) {
        let flash = self.is_animated();
        let mut squares = self.imp().squares.borrow_mut();
        if let Some(place) = squares.find(path) {
            if fraction >= 1.0 {
                squares.finish(place, flash);
            } else {
                squares.work(place, fraction);
            }
        }
        drop(squares);
        self.animate();
    }

    /// Mark everything done, or only what is (not) built here.
    pub fn finish(&self, build: Option<bool>) {
        let mut squares = self.imp().squares.borrow_mut();
        for place in 0..squares.pieces.len() {
            if build.is_none_or(|build| squares.pieces[place].task.build == build) {
                squares.finish(place, false);
            }
        }
        drop(squares);
        self.animate();
    }

    /// Which app each package belongs to, by its path.
    pub fn explain(&self, mut found: HashMap<String, Origin>) {
        for piece in &mut self.imp().squares.borrow_mut().pieces {
            piece.origin = found.remove(&piece.task.path);
        }
        self.refresh();
    }

    /// How many are done, and how many there are.
    pub fn count(&self) -> (usize, usize) {
        let squares = self.imp().squares.borrow();
        (squares.done, squares.pieces.len())
    }

    /// Names of those at work.
    pub fn working(&self) -> Vec<String> {
        let squares = self.imp().squares.borrow();
        let working = squares.active.iter();
        working
            .map(|place| squares.pieces[*place].task.name.clone())
            .collect()
    }

    /// Bring the numbers next to the pointer up to date.
    pub fn refresh(&self) {
        let squares = self.imp().squares.borrow();
        match squares.pointed {
            Some(place) => self.imp().tip.show(&squares.pieces[place]),
            None => self.imp().tip.hide(),
        }
    }

    fn point(&self, at: Option<(f64, f64)>) {
        let (changed, square) = {
            let mut squares = self.imp().squares.borrow_mut();
            let place = at.and_then(|(x, y)| squares.place_at(x, y));
            let changed = place != squares.pointed;
            squares.pointed = place;
            (changed, place.map(|place| squares.square(place)))
        };
        if changed {
            self.refresh();
            self.queue_draw();
        }
        // Also when the page scrolled below the pointer.
        let page = self.tip().parent();
        if let (Some(square), Some(page)) = (square, page) {
            let corner = graphene::Point::new(square.x as f32, square.y as f32);
            if let Some(corner) = self.compute_point(&page, &corner) {
                let side = square.side as f32;
                let area = graphene::Rect::new(corner.x(), corner.y(), side, side);
                self.imp().tip.place(&page, &area);
            }
        }
    }

    /// Without frames a flash would stay.
    fn is_animated(&self) -> bool {
        self.is_mapped() && self.settings().is_gtk_enable_animations()
    }

    pub(super) fn animate(&self) {
        if !self.is_animated() {
            self.queue_draw();
        } else if !self.imp().ticking.replace(true) {
            self.add_tick_callback(|board, _| board.tick());
        }
    }

    fn tick(&self) -> glib::ControlFlow {
        /// A second; more is not visible in a slow pulse.
        const FRAMES: f64 = 24.0;
        let now = clock();
        if now - self.imp().drawn.get() < 1.0 / FRAMES {
            return glib::ControlFlow::Continue;
        }
        self.imp().drawn.set(now);
        self.queue_draw();
        if self.imp().squares.borrow_mut().is_moving(now) {
            return glib::ControlFlow::Continue;
        }
        self.imp().ticking.set(false);
        glib::ControlFlow::Break
    }
}

#[cfg(test)]
mod tests {
    use super::imp::Squares;
    use super::pieces::PieceState;
    use super::*;
    use crate::structures::PackageDetails;

    #[test]
    fn squares_work_and_finish_once() {
        let task = |path: &str, build| PackageTask {
            path: path.into(),
            name: path.into(),
            size: 5,
            build,
            details: PackageDetails::default(),
        };
        let mut squares = Squares::new(vec![task("a", false), task("b", true)]);
        let (a, b) = (squares.find("a").unwrap(), squares.find("b").unwrap());
        squares.work(a, 0.5);
        assert_eq!((squares.active.as_slice(), squares.done), (&[a][..], 0));
        squares.finish(a, true);
        squares.finish(a, true);
        squares.work(a, 0.1);
        squares.finish(b, false);
        assert!(squares.active.is_empty() && squares.find("c").is_none());
        assert_eq!(squares.done, 2);
        assert_eq!(squares.pieces[a].state, PieceState::Done);
        assert!(squares.is_moving(clock()));
        assert!(!squares.is_moving(clock() + 5.0));
    }
}
