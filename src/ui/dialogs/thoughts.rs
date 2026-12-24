use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{glib, pango};

use crate::structures::AnswerPart;
use crate::ui::{Language, Painter, label};

/// What the assistant is writing now.
struct Section {
    part: AnswerPart,
    /// Where it begins, in characters.
    start: i32,
    text: String,
}

/// What the assistant thinks and writes, as it happens.
pub struct Thoughts {
    pub root: gtk::Box,
    pub heading: gtk::Label,
    buffer: gtk::TextBuffer,
    title: gtk::TextTag,
    /// Long lines are not wrapped.
    answer: gtk::TextTag,
    problem: gtk::TextTag,
    painter: Painter,
    section: RefCell<Option<Section>>,
    /// It will be coloured in a moment.
    waiting: Cell<bool>,
    /// Whether it scrolls along with the text.
    follow: Cell<bool>,
}

impl Thoughts {
    pub fn new() -> Rc<Self> {
        let heading = label("", &["heading"]);
        heading.set_margin_start(4);
        let view = gtk::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .wrap_mode(gtk::WrapMode::WordChar)
            .top_margin(10)
            .bottom_margin(10)
            .left_margin(12)
            .right_margin(12)
            .build();
        let port = gtk::ScrolledWindow::builder()
            .child(&view)
            .height_request(250)
            .css_classes(["card"])
            .overlay_scrolling(false)
            .build();
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .visible(false)
            .build();
        root.append(&heading);
        root.append(&port);

        let buffer = view.buffer();
        let add_tag = |tag: gtk::TextTag| {
            buffer.tag_table().add(&tag);
            tag
        };
        let code = || gtk::TextTag::builder().family("monospace").scale(0.88);
        let this = Rc::new(Self {
            root,
            heading,
            title: add_tag(
                gtk::TextTag::builder()
                    .weight(pango::ffi::PANGO_WEIGHT_BOLD)
                    .scale(0.9)
                    .build(),
            ),
            answer: add_tag(code().wrap_mode(gtk::WrapMode::None).build()),
            problem: add_tag(code().build()),
            painter: Painter::new(&buffer, adw::StyleManager::default().is_dark()),
            buffer,
            section: RefCell::new(None),
            waiting: Cell::new(false),
            follow: Cell::new(true),
        });
        this.follow_text(&port);
        this
    }

    /// Follow the text, until the user scrolls up to read; at the end again, go
    /// on. Only the wheel, a touchpad or the bar count: laying out text moves
    /// it too.
    fn follow_text(self: &Rc<Self>, port: &gtk::ScrolledWindow) {
        let wheel = gtk::EventControllerScroll::builder()
            .flags(gtk::EventControllerScrollFlags::VERTICAL)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        wheel.connect_scroll(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, _, down| {
                if down < 0.0 {
                    this.follow.set(false);
                }
                glib::Propagation::Proceed // the scrolling itself still happens
            }
        ));
        port.add_controller(wheel);
        let press = gtk::GestureClick::builder()
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        press.connect_pressed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_, _, _, _| this.follow.set(false)
        ));
        port.vscrollbar().add_controller(press);

        let place = port.vadjustment();
        place.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |place| {
                if this.follow.get() {
                    place.set_value(place.upper());
                }
            }
        ));
        place.connect_value_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |place| {
                if place.value() >= place.upper() - place.page_size() - 5.0 {
                    this.follow.set(true);
                }
            }
        ));
    }

    fn insert(&self, text: &str, tag: Option<&gtk::TextTag>) {
        let tags: Vec<&gtk::TextTag> = tag.into_iter().collect();
        self.buffer
            .insert_with_tags(&mut self.buffer.end_iter(), text, &tags);
    }

    /// `name` is the assistant's.
    pub fn add(self: &Rc<Self>, name: &str, part: AnswerPart, text: &str) {
        self.root.set_visible(true);
        let mut text = text;
        let is_new = self
            .section
            .borrow()
            .as_ref()
            .is_none_or(|section| section.part != part);
        if is_new {
            self.paint();
            let title = match part {
                AnswerPart::Thinking => format!("{name} thinks"),
                AnswerPart::Answer => format!("{name} writes"),
                AnswerPart::Problem => "That did not work".into(),
            };
            let gap = if self.buffer.char_count() > 0 {
                "\n\n"
            } else {
                ""
            };
            self.insert(&format!("{gap}{title}\n"), Some(&self.title));
            text = text.trim_start_matches('\n');
            self.section.replace(Some(Section {
                part,
                start: self.buffer.char_count(),
                text: String::new(),
            }));
        }
        self.insert(
            text,
            match part {
                AnswerPart::Thinking => None,
                AnswerPart::Answer => Some(&self.answer),
                AnswerPart::Problem => Some(&self.problem),
            },
        );
        if part == AnswerPart::Thinking {
            return;
        }
        if let Some(section) = self.section.borrow_mut().as_mut() {
            section.text += text;
        }
        if !self.waiting.replace(true) {
            glib::timeout_add_local_once(
                Duration::from_millis(80),
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move || this.paint()
                ),
            );
        }
    }

    /// Colour the current answer; what is written next can change it.
    pub fn paint(&self) {
        if !self.waiting.replace(false) {
            return;
        }
        if let Some(section) = self.section.borrow().as_ref() {
            let language = if section.part == AnswerPart::Problem {
                Language::Error
            } else {
                Language::Code
            };
            self.painter.paint(section.start, &section.text, language);
        }
    }
}
