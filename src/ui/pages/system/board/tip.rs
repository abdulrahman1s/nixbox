use gtk::graphene;
use gtk::prelude::*;

use crate::ui::pages::parts::column;
use crate::ui::pages::system::board::pieces::Piece;
use crate::ui::{label, paragraph};

/// What the square under the pointer is. A GTK tooltip only comes up after a
/// moment in which nothing on the page changes, so never during an update. It
/// belongs on top of the page, as an overlay.
pub struct Tip {
    pub root: gtk::Box,
    name: gtk::Label,
    lines: gtk::Label,
}

impl Default for Tip {
    fn default() -> Self {
        let name = label("", &["app-name"]);
        let lines = paragraph("", &["caption", "numbers"]);
        let root = column(2);
        root.add_css_class("board-tip");
        root.set_visible(false);
        root.set_can_target(false);
        root.set_halign(gtk::Align::Start);
        root.set_valign(gtk::Align::Start);
        for text in [&name, &lines] {
            text.set_max_width_chars(44);
            root.append(text);
        }
        Self { root, name, lines }
    }
}

impl Tip {
    pub fn show(&self, piece: &Piece) {
        let origin = piece.origin.as_ref();
        self.name
            .set_label(origin.map_or(&piece.task.name, |origin| &origin.name));
        self.lines.set_label(&piece.describe().join("\n"));
        self.root.set_visible(true);
    }

    pub fn hide(&self) {
        self.root.set_visible(false);
    }

    /// Next to `area` of the overlay, on the side with room for it.
    pub fn place(&self, page: &gtk::Widget, area: &graphene::Rect) {
        // GTK counts the margins, which are where the tip is now, as its size.
        let (start, above) = (self.root.margin_start(), self.root.margin_top());
        let width = self.root.measure(gtk::Orientation::Horizontal, -1).1 - start;
        let height = self
            .root
            .measure(gtk::Orientation::Vertical, width + start)
            .1
            - above;
        let beside = |from: f32, side: f32, size: i32, room: i32| {
            let after = (from + side) as i32 + 10;
            let place = if after + size > room {
                from as i32 - size - 10
            } else {
                after
            };
            place.max(0)
        };
        self.root
            .set_margin_start(beside(area.x(), area.width(), width, page.width()));
        self.root
            .set_margin_top(beside(area.y(), area.height(), height, page.height()));
    }
}
