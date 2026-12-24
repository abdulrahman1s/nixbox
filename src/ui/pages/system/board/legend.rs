use std::cell::Cell;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use crate::ui::label;
use crate::ui::pages::colors::is_dark;
use crate::ui::pages::system::board::drawing::{Look, Square};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Swatch {
        pub look: Cell<Look>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Swatch {
        const NAME: &'static str = "NixboxSwatch";
        type Type = super::Swatch;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Swatch {}

    impl WidgetImpl for Swatch {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let color = self.look.get().color(is_dark());
            let square = Square {
                x: 0.0,
                y: 0.0,
                side: 12.0,
            };
            square.fill(
                snapshot,
                &color.unwrap_or_else(|| self.obj().color().with_alpha(0.12)),
            );
        }
    }
}

glib::wrapper! {
    /// A square that explains a colour.
    pub struct Swatch(ObjectSubclass<imp::Swatch>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Swatch {
    fn new(look: Look) -> Self {
        let swatch: Self = glib::Object::builder()
            .property("width-request", 12)
            .property("height-request", 12)
            .property("valign", gtk::Align::Center)
            .property("accessible-role", gtk::AccessibleRole::Presentation)
            .build();
        swatch.imp().look.set(look);
        swatch
    }
}

pub fn legend() -> gtk::Box {
    let row = gtk::Box::builder()
        .spacing(5)
        .halign(gtk::Align::End)
        .build();
    let downloaded = [0, 1, 2, 3].map(Look::Downloaded);
    for (text, looks) in [
        ("Waiting", &[Look::Waiting][..]),
        ("Now", &[Look::Working]),
        ("Built", &[Look::Built]),
        ("Downloaded", &downloaded),
    ] {
        let text = label(text, &["caption", "dim-label"]);
        text.set_margin_start(8);
        row.append(&text);
        for look in looks {
            row.append(&Swatch::new(*look));
        }
    }
    row
}
