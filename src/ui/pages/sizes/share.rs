use std::cell::Cell;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene, gsk};

use crate::ui::pages::colors::{Slot, slot_color};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Share {
        pub share: Cell<f64>,
        pub slot: Cell<Slot>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Share {
        const NAME: &'static str = "NixboxShare";
        type Type = super::Share;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Share {}

    impl WidgetImpl for Share {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let (width, height) = (self.obj().width() as f32, self.obj().height() as f32);
            let track = self.obj().color().with_alpha(0.12);
            let filled = (width * self.share.get().min(1.0) as f32).max(2.0);
            for (length, color) in [(width, track), (filled, slot_color(self.slot.get(), 0.0))] {
                let area = graphene::Rect::new(0.0, 0.0, length, height);
                snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(
                    area,
                    (length / 2.0).min(3.0),
                ));
                snapshot.append_color(&color, &area);
                snapshot.pop();
            }
        }
    }
}

glib::wrapper! {
    /// A small bar with the share of the whole; its colour is the ring's.
    pub struct Share(ObjectSubclass<imp::Share>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Share {
    pub fn new() -> Self {
        glib::Object::builder()
            .property("width-request", 52)
            .property("height-request", 8)
            .property("valign", gtk::Align::Center)
            .property("accessible-role", gtk::AccessibleRole::Presentation)
            .build()
    }

    pub fn show(&self, share: f64, slot: Slot) {
        self.imp().share.set(share);
        self.imp().slot.set(slot);
        self.set_tooltip_text(Some(&format!("{:.1}%", share * 100.0)));
        self.queue_draw();
    }
}
