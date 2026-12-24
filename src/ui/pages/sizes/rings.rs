use std::cell::{OnceCell, RefCell};
use std::f64::consts::{PI, TAU};
use std::sync::Arc;

use gtk::glib::clone;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};

use crate::structures::SizePart;
use crate::ui::pages::colors::{Slot, slot_color};
use crate::ui::pages::sizes::measured::slots;
use crate::ui::set_spoken;
use crate::utils::human_size_or;

type Open = Box<dyn Fn(&Arc<SizePart>)>;

const RINGS: usize = 5;

/// Radians; thinner slices are left out.
const SMALLEST: f64 = 0.012;

struct Slice {
    part: Arc<SizePart>,
    /// 1 is the innermost.
    ring: usize,
    start: f64,
    sweep: f64,
    slot: Slot,
}

/// Each ring holds the dependencies of the ring inside it.
fn lay_out(root: &SizePart) -> Vec<Slice> {
    fn below(
        found: &mut Vec<Slice>,
        part: &SizePart,
        start: f64,
        sweep: f64,
        ring: usize,
        slots: &[Slot],
    ) {
        let mut start = start;
        for (number, child) in part.parts.iter().enumerate() {
            let angle = sweep * child.size as f64 / part.size.max(1) as f64;
            if angle < SMALLEST {
                break; // the rest is smaller still
            }
            // Further out a slice has the colour of the one it belongs to.
            let slot = slots[number.min(slots.len() - 1)];
            found.push(Slice {
                part: child.clone(),
                ring,
                start,
                sweep: angle,
                slot,
            });
            if ring < RINGS {
                below(found, child, start, angle, ring + 1, &[slot]);
            }
            start += angle;
        }
    }
    let mut found = Vec::new();
    if root.size > 0 && !root.parts.is_empty() {
        below(&mut found, root, 0.0, TAU, 1, &slots(root));
    }
    found
}

#[derive(Clone, Copy)]
struct Geometry {
    x: f64,
    y: f64,
    /// Radius.
    hole: f64,
    /// Of one ring.
    width: f64,
}

/// A ring segment with a gap of two pixels to its neighbours.
fn slice_path(at: Geometry, slice: &Slice) -> gsk::Path {
    let builder = gsk::PathBuilder::new();
    let inside = at.hole + (slice.ring - 1) as f64 * at.width;
    let (outer, inner) = (inside + at.width - 1.0, inside + 1.0);
    if slice.sweep > TAU - 0.001 {
        for radius in [outer, inner] {
            builder.add_circle(
                &graphene::Point::new(at.x as f32, at.y as f32),
                radius as f32,
            );
        }
        return builder.to_path();
    }
    let point = |radius: f64, angle: f64| {
        (
            (at.x + radius * angle.cos()) as f32,
            (at.y + radius * angle.sin()) as f32,
        )
    };
    // Starts at the top and goes round clockwise.
    let start = slice.start - PI / 2.0;
    let ends = |radius: f64| {
        let gap = (1.0 / radius).min(slice.sweep * 0.3);
        (start + gap, start + slice.sweep - gap)
    };
    let ((a, b), (c, d)) = (ends(outer), ends(inner));
    let arc = |radius: f64, large: bool, clockwise: bool, (x, y): (f32, f32)| {
        let radius = radius as f32;
        builder.svg_arc_to(radius, radius, 0.0, large, clockwise, x, y);
    };
    let (x, y) = point(outer, a);
    builder.move_to(x, y);
    arc(outer, b - a > PI, true, point(outer, b));
    let (x, y) = point(inner, d);
    builder.line_to(x, y);
    arc(inner, d - c > PI, false, point(inner, c));
    builder.close();
    builder.to_path()
}

fn full_name(part: &SizePart) -> String {
    format!("{} {}", part.name, part.version).trim().into()
}

struct Words<'a> {
    text: &'a str,
    /// Of the middle.
    x: f64,
    y: f64,
    width: f64,
    scale: f64,
    weight: pango::Weight,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Rings {
        pub(super) root: RefCell<Option<Arc<SizePart>>>,
        pub(super) slices: RefCell<Vec<Slice>>,
        pub(super) hovered: RefCell<Option<Arc<SizePart>>>,
        pub(super) on_open: OnceCell<Open>,
        pub(super) on_up: OnceCell<Box<dyn Fn()>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Rings {
        const NAME: &'static str = "NixboxRings";
        type Type = super::Rings;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Rings {
        fn constructed(&self) {
            self.parent_constructed();
            let widget = self.obj();
            let motion = gtk::EventControllerMotion::new();
            motion.connect_motion(clone!(
                #[weak]
                widget,
                move |_, x, y| widget.hover(widget.part_at(x, y))
            ));
            motion.connect_leave(clone!(
                #[weak]
                widget,
                move |_| widget.hover(None)
            ));
            let click = gtk::GestureClick::new();
            click.connect_released(clone!(
                #[weak]
                widget,
                move |_, _, x, y| widget.click(x, y)
            ));
            widget.add_controller(motion);
            widget.add_controller(click);
            adw::StyleManager::default().connect_dark_notify(clone!(
                #[weak]
                widget,
                move |_| widget.queue_draw()
            ));
        }
    }

    impl WidgetImpl for Rings {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let root = self.root.borrow();
            let Some(root) = root.as_ref() else {
                return;
            };
            let (widget, hovered) = (self.obj(), self.hovered.borrow());
            let at = widget.geometry();
            for slice in self.slices.borrow().iter() {
                let fade = 0.13 * (slice.ring - 1) as f32;
                let fade = match hovered.as_ref() {
                    Some(part) if Arc::ptr_eq(part, &slice.part) => (fade - 0.25).max(0.0),
                    Some(_) => (fade + 0.2).min(0.8),
                    None => fade,
                };
                snapshot.append_fill(
                    &slice_path(at, slice),
                    gsk::FillRule::EvenOdd,
                    &slot_color(slice.slot, fade),
                );
            }
            let shown = hovered.as_ref().unwrap_or(root);
            widget.write(
                snapshot,
                Words {
                    text: &human_size_or(shown.size, "0 MB"),
                    x: at.x,
                    y: at.y - at.hole * 0.16,
                    width: at.hole * 1.7,
                    scale: 1.35,
                    weight: pango::Weight::Bold,
                },
            );
            widget.write(
                snapshot,
                Words {
                    text: &full_name(shown),
                    x: at.x,
                    y: at.y + at.hole * 0.28,
                    width: at.hole * 1.6,
                    scale: 0.85,
                    weight: pango::Weight::Normal,
                },
            );
        }

        fn query_tooltip(&self, x: i32, y: i32, _keyboard: bool, tooltip: &gtk::Tooltip) -> bool {
            let part = self.obj().part_at(f64::from(x), f64::from(y));
            let root = self.root.borrow();
            let (Some(part), Some(root)) = (part, root.as_ref()) else {
                return false;
            };
            if Arc::ptr_eq(&part, root) {
                return false;
            }
            tooltip.set_text(Some(&format!(
                "{}\n{}, {:.1}%",
                full_name(&part),
                human_size_or(part.size, "Under 1 MB"),
                part.size as f64 / root.size.max(1) as f64 * 100.0
            )));
            true
        }
    }
}

glib::wrapper! {
    /// A package in the middle of rings with what it needs.
    pub struct Rings(ObjectSubclass<imp::Rings>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Rings {
    pub fn new(on_open: impl Fn(&Arc<SizePart>) + 'static, on_up: impl Fn() + 'static) -> Self {
        let rings: Self = glib::Object::builder()
            .property("hexpand", true)
            .property("vexpand", true)
            .property("has-tooltip", true)
            .property("accessible-role", gtk::AccessibleRole::Img)
            .property("width-request", 200)
            .property("height-request", 200)
            .build();
        let _ = rings.imp().on_open.set(Box::new(on_open));
        let _ = rings.imp().on_up.set(Box::new(on_up));
        rings
    }

    pub fn show(&self, root: &Arc<SizePart>) {
        self.imp().slices.replace(lay_out(root));
        self.imp().root.replace(Some(root.clone()));
        self.imp().hovered.take();
        set_spoken(
            self,
            &format!(
                "Sizes of the parts of {}; the list has the same numbers",
                root.name
            ),
        );
        self.queue_draw();
    }

    fn geometry(&self) -> Geometry {
        let (width, height) = (f64::from(self.width()), f64::from(self.height()));
        let radius = (width.min(height) / 2.0 - 8.0).max(40.0);
        Geometry {
            x: width / 2.0,
            y: height / 2.0,
            hole: radius * 0.32,
            width: radius * 0.68 / RINGS as f64,
        }
    }

    fn write(&self, snapshot: &gtk::Snapshot, words: Words) {
        let layout = self.create_pango_layout(Some(words.text));
        let mut font = self.pango_context().font_description().unwrap_or_default();
        font.set_size((f64::from(font.size()) * words.scale) as i32);
        font.set_weight(words.weight);
        layout.set_font_description(Some(&font));
        layout.set_width((words.width * f64::from(pango::SCALE)) as i32);
        layout.set_ellipsize(pango::EllipsizeMode::End);
        layout.set_alignment(pango::Alignment::Center);
        // A small ring gets small text.
        while layout.is_ellipsized() && font.size() > 8 * pango::SCALE {
            font.set_size((f64::from(font.size()) * 0.9) as i32);
            layout.set_font_description(Some(&font));
        }
        let height = f64::from(layout.pixel_size().1);
        let color: gdk::RGBA = self.color();
        snapshot.save();
        snapshot.translate(&graphene::Point::new(
            (words.x - words.width / 2.0) as f32,
            (words.y - height / 2.0) as f32,
        ));
        snapshot.append_layout(&layout, &color);
        snapshot.restore();
    }

    /// The part under a point; the root for the hole.
    fn part_at(&self, x: f64, y: f64) -> Option<Arc<SizePart>> {
        let root = self.imp().root.borrow().clone()?;
        let at = self.geometry();
        let distance = (x - at.x).hypot(y - at.y);
        if distance < at.hole {
            return Some(root);
        }
        let ring = ((distance - at.hole) / at.width) as usize + 1;
        let angle = ((y - at.y).atan2(x - at.x) + PI / 2.0).rem_euclid(TAU);
        let slices = self.imp().slices.borrow();
        let found = slices.iter().find(|slice| {
            slice.ring == ring && (slice.start..slice.start + slice.sweep).contains(&angle)
        });
        found.map(|slice| slice.part.clone())
    }

    fn is_root(&self, part: &Arc<SizePart>) -> bool {
        let root = self.imp().root.borrow();
        root.as_ref().is_some_and(|root| Arc::ptr_eq(root, part))
    }

    fn hover(&self, part: Option<Arc<SizePart>>) {
        let part = part.filter(|part| !self.is_root(part));
        let place = |part: &Option<Arc<SizePart>>| part.as_ref().map(Arc::as_ptr);
        if place(&part) != place(&self.imp().hovered.borrow()) {
            self.set_cursor_from_name(part.as_ref().map(|_| "pointer"));
            self.imp().hovered.replace(part);
            self.queue_draw();
        }
    }

    fn click(&self, x: f64, y: f64) {
        match self.part_at(x, y) {
            Some(part) if self.is_root(&part) => {
                if let Some(up) = self.imp().on_up.get() {
                    up();
                }
            }
            Some(part) => {
                if let Some(open) = self.imp().on_open.get() {
                    open(&part);
                }
            }
            None => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structures::PartKind;

    #[test]
    fn slices_go_round_and_the_smallest_are_left_out() {
        let part = |place, size, parts: Vec<Arc<SizePart>>| {
            Arc::new(SizePart {
                size,
                parts,
                ..SizePart::group(PartKind::Package(place), "x")
            })
        };
        let root = part(
            0,
            1000,
            vec![
                part(1, 750, vec![part(2, 750, Vec::new())]),
                part(3, 249, Vec::new()),
                part(4, 1, Vec::new()),
            ],
        );
        let found: Vec<(Option<usize>, usize, Slot)> = lay_out(&root)
            .iter()
            .map(|slice| (slice.part.package(), slice.ring, slice.slot))
            .collect();
        assert_eq!(
            found,
            [
                (Some(1), 1, Some(0)),
                (Some(2), 2, Some(0)),
                (Some(3), 1, Some(1))
            ]
        );
        assert!(lay_out(&part(0, 0, Vec::new())).is_empty());
    }
}
