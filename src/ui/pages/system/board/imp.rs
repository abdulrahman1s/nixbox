use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use gtk::gdk::RGBA;
use gtk::glib::clone;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene, pango};

use crate::structures::PackageTask;
use crate::ui::pages::colors::is_dark;
use crate::ui::pages::system::board::drawing::{Look, Square};
use crate::ui::pages::system::board::pieces::{
    Group, HEADING, Piece, PieceState, arrange, clock, group_pieces, measure_height, shade,
};
use crate::ui::pages::system::board::tip::Tip;

/// Seconds a square stays bright after it is finished.
const FLASH: f64 = 0.7;

/// Everything the board shows. Pieces are known by their place in the list.
#[derive(Default)]
pub struct Squares {
    pub pieces: Vec<Piece>,
    by_path: HashMap<String, usize>,
    groups: Vec<Group>,
    /// The group of each piece and its number there.
    spots: Vec<(usize, usize)>,
    /// At work, in the order they began.
    pub active: Vec<usize>,
    /// Just finished.
    fresh: Vec<usize>,
    pub done: usize,
    /// Under the pointer.
    pub pointed: Option<usize>,
    /// What the finished drawings were made for.
    look: Option<(bool, RGBA)>,
}

impl Squares {
    pub fn new(tasks: Vec<PackageTask>) -> Self {
        let pieces: Vec<Piece> = tasks.into_iter().map(Piece::new).collect();
        let groups = group_pieces(&pieces);
        let mut spots = vec![(0, 0); pieces.len()];
        for (at, group) in groups.iter().enumerate() {
            for (number, place) in group.pieces.iter().enumerate() {
                spots[*place] = (at, number);
            }
        }
        let paths = pieces.iter().enumerate();
        Self {
            by_path: paths
                .map(|(place, piece)| (piece.task.path.clone(), place))
                .collect(),
            pieces,
            groups,
            spots,
            ..Self::default()
        }
    }

    pub fn find(&self, path: &str) -> Option<usize> {
        self.by_path.get(path).copied()
    }

    pub fn work(&mut self, place: usize, fraction: f64) {
        let piece = &mut self.pieces[place];
        if piece.state == PieceState::Done {
            return;
        }
        piece.started.get_or_insert_with(clock);
        (piece.state, piece.fraction) = (PieceState::Working, fraction);
        if !self.active.contains(&place) {
            self.active.push(place);
        }
    }

    pub fn finish(&mut self, place: usize, flash: bool) {
        let piece = &mut self.pieces[place];
        if piece.state == PieceState::Done {
            return;
        }
        (piece.state, piece.fraction, piece.finished) = (PieceState::Done, 1.0, clock());
        self.active.retain(|other| *other != place);
        self.done += 1;
        let (group, number) = self.spots[place];
        let group = &mut self.groups[group];
        group.done += 1;
        group.lines.remove(&(number / group.across));
        if flash {
            self.fresh.push(place);
        }
    }

    /// Whether something still has to be drawn again and again.
    pub fn is_moving(&mut self, now: f64) -> bool {
        let pieces = &self.pieces;
        self.fresh
            .retain(|place| now - pieces[*place].finished < FLASH);
        !self.active.is_empty() || !self.fresh.is_empty()
    }

    pub fn square(&self, place: usize) -> Square {
        let (group, number) = self.spots[place];
        self.groups[group].square(number)
    }

    pub fn place_at(&self, x: f64, y: f64) -> Option<usize> {
        let below = |group: &&Group| y >= group.top;
        let group = self.groups.iter().rev().find(below)?;
        let (column, row) = (x / group.pitch, (y - group.top) / group.pitch);
        if column < 0.0 || column as usize >= group.across {
            return None;
        }
        let number = row as usize * group.across + column as usize;
        group.pieces.get(number).copied()
    }
}

impl Group {
    fn square(&self, number: usize) -> Square {
        let (row, column) = (number / self.across, number % self.across);
        Square {
            x: column as f64 * self.pitch,
            y: self.top + row as f64 * self.pitch,
            side: self.pitch - (self.pitch * 0.18).max(1.5),
        }
    }
}

#[derive(Default)]
pub struct Board {
    pub tip: Tip,
    pub squares: RefCell<Squares>,
    pub ticking: Cell<bool>,
    /// When the last frame was asked for.
    pub drawn: Cell<f64>,
    /// When the liquids last moved.
    poured: Cell<f64>,
}

#[glib::object_subclass]
impl ObjectSubclass for Board {
    const NAME: &'static str = "NixboxBoard";
    type Type = super::Board;
    type ParentType = gtk::Widget;
}

impl ObjectImpl for Board {
    fn constructed(&self) {
        self.parent_constructed();
        let board = self.obj();
        let pointer = gtk::EventControllerMotion::new();
        pointer.connect_motion(clone!(
            #[weak]
            board,
            move |_, x, y| board.point(Some((x, y)))
        ));
        pointer.connect_leave(clone!(
            #[weak]
            board,
            move |_| board.point(None)
        ));
        board.add_controller(pointer);
    }
}

impl WidgetImpl for Board {
    /// What began while the page was hidden moves from now on.
    fn map(&self) {
        self.parent_map();
        self.obj().animate();
    }

    fn request_mode(&self) -> gtk::SizeRequestMode {
        gtk::SizeRequestMode::HeightForWidth
    }

    fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
        if orientation == gtk::Orientation::Horizontal {
            return (200, 480, -1, -1);
        }
        let width = match (for_size, self.obj().width()) {
            (1.., _) => for_size,
            (_, 0) => 480,
            (_, width) => width,
        };
        let height = measure_height(&self.squares.borrow().groups, f64::from(width));
        let height = height.ceil() as i32;
        (height, height, -1, -1)
    }

    fn size_allocate(&self, width: i32, _height: i32, _baseline: i32) {
        arrange(&mut self.squares.borrow_mut().groups, f64::from(width));
    }

    fn snapshot(&self, snapshot: &gtk::Snapshot) {
        let squares = &mut *self.squares.borrow_mut();
        let (dark, now, text) = (is_dark(), clock(), self.obj().color());
        if squares.look != Some((dark, text)) {
            squares.look = Some((dark, text));
            for group in &mut squares.groups {
                group.lines.clear();
            }
        }
        for group in &mut squares.groups {
            self.draw_heading(snapshot, group, &text);
            draw_resting(snapshot, group, &squares.pieces, dark, &text);
        }

        let follow = ((now - self.poured.replace(now)) * 5.0).min(1.0);
        let working = Look::Working.color(dark).unwrap_or(text);
        for place in squares.active.clone() {
            let (square, sway) = (squares.square(place), squares.spots[place].1 as f64);
            let piece = &mut squares.pieces[place];
            // Nix does not say how far a build is, so its liquid only sways.
            let level = if piece.task.build {
                0.5 + 0.2 * (now * 2.0 + sway).sin()
            } else {
                piece.fraction
            };
            piece.liquid += (level - piece.liquid) * follow;
            square.glass(snapshot, piece.liquid, now * 4.0 + sway, &working);
        }
        for place in &squares.fresh {
            let left = 1.0 - (now - squares.pieces[*place].finished) / FLASH;
            if left > 0.0 {
                let light = RGBA::WHITE.with_alpha(0.75 * left as f32);
                squares
                    .square(*place)
                    .grown(2.0 * left)
                    .fill(snapshot, &light);
            }
        }
        if let Some(place) = squares.pointed {
            squares.square(place).ring(snapshot, &text);
        }
    }
}

impl Board {
    fn draw_heading(&self, snapshot: &gtk::Snapshot, group: &Group, text: &RGBA) {
        let board = self.obj();
        let layout = |words: &str| board.create_pango_layout(Some(words));
        let (title, note) = (layout(group.title), layout(group.note));
        let count = layout(&group.describe_count());
        let (bold, small) = (pango::AttrList::new(), pango::AttrList::new());
        bold.insert(pango::AttrInt::new_weight(pango::Weight::Bold));
        small.insert(pango::AttrFloat::new_scale(0.82));
        small.insert(pango::AttrFontFeatures::new("tnum=1"));
        title.set_attributes(Some(&bold));
        note.set_attributes(Some(&small));
        count.set_attributes(Some(&small));

        let baseline =
            |layout: &pango::Layout| f64::from(layout.baseline()) / f64::from(pango::SCALE);
        let base = group.top - HEADING + baseline(&title);
        let quiet = text.with_alpha(text.alpha() * 0.6);
        let after = title.pixel_size().0 + 8;
        let end = board.width() - count.pixel_size().0;
        for (layout, x, color) in [
            (title, 0, text),
            (note, after, &quiet),
            (count, end, &quiet),
        ] {
            snapshot.save();
            snapshot.translate(&graphene::Point::new(
                x as f32,
                (base - baseline(&layout)) as f32,
            ));
            snapshot.append_layout(&layout, color);
            snapshot.restore();
        }
    }
}

/// The rows of a group, kept until one of their squares is finished.
fn draw_resting(
    snapshot: &gtk::Snapshot,
    group: &mut Group,
    pieces: &[Piece],
    dark: bool,
    text: &RGBA,
) {
    let empty = text.with_alpha(0.09);
    for row in 0..group.rows() {
        if !group.lines.contains_key(&row) {
            let drawing = gtk::Snapshot::new();
            let start = row * group.across;
            for number in start..(start + group.across).min(group.pieces.len()) {
                let piece = &pieces[group.pieces[number]];
                let look = match piece.state {
                    PieceState::Done if piece.task.build => Look::Built,
                    PieceState::Done => Look::Downloaded(shade(piece.task.size)),
                    _ => Look::Waiting,
                };
                let color = look.color(dark).unwrap_or(empty);
                group.square(number).fill(&drawing, &color);
            }
            if let Some(line) = drawing.to_node() {
                group.lines.insert(row, line);
            }
        }
        if let Some(line) = group.lines.get(&row) {
            snapshot.append_node(line);
        }
    }
}
