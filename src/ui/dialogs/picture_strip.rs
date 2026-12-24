use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::ui::dialogs::weakly;
use crate::ui::{icon_button, paragraph, run_in_background, set_spoken};
use crate::utils::{Error, MOST_PICTURES, Result, is_picture, prepare_picture, thumbnail};

const WIDTH: i32 = 128;
const HEIGHT: i32 = 80;

struct Picture {
    number: u32,
    /// As the assistant gets it.
    data: Vec<u8>,
    small: gdk::Texture,
}

/// Something that was dropped or pasted.
enum Source {
    Texture(gdk::Texture),
    File(gio::File),
}

/// Pictures that go to the assistant, small, each with a button to take it out.
pub struct PictureStrip {
    pub root: gtk::Box,
    shown: gtk::FlowBox,
    trouble: gtk::Label,
    pictures: RefCell<Vec<Picture>>,
    next: Cell<u32>,
    on_change: Box<dyn Fn()>,
}

/// The picture for the assistant and the small one, made on another thread.
fn prepare(data: &[u8]) -> Result<(Vec<u8>, gdk::Texture)> {
    let data = prepare_picture(data)?;
    let small = thumbnail(&data, WIDTH * 2, HEIGHT * 2)?;
    Ok((data, gdk::Texture::for_pixbuf(&small)))
}

impl PictureStrip {
    /// `on_change` runs when a picture came or went.
    pub fn new(on_change: impl Fn() + 'static) -> Rc<Self> {
        let shown = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(8)
            .row_spacing(8)
            .max_children_per_line(MOST_PICTURES as u32)
            .halign(gtk::Align::Start)
            .visible(false)
            .build();
        let trouble = paragraph("", &["error", "caption"]);
        trouble.set_visible(false);
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .visible(false)
            .build();
        root.append(&shown);
        root.append(&trouble);
        Rc::new(Self {
            root,
            shown,
            trouble,
            pictures: RefCell::new(Vec::new()),
            next: Cell::new(1),
            on_change: Box::new(on_change),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.pictures.borrow().is_empty()
    }

    pub fn pictures(&self) -> Vec<Vec<u8>> {
        let pictures = self.pictures.borrow();
        pictures
            .iter()
            .map(|picture| picture.data.clone())
            .collect()
    }

    pub fn complain(&self, trouble: &str) {
        self.trouble.set_label(trouble);
        self.trouble.set_visible(!trouble.is_empty());
        self.root
            .set_visible(!trouble.is_empty() || !self.is_empty());
    }

    /// Add a picture, or the pictures among files. False when there is none.
    pub fn take(self: &Rc<Self>, value: &glib::Value) -> bool {
        let found: Vec<Source> = if let Ok(texture) = value.get::<gdk::Texture>() {
            vec![Source::Texture(texture)]
        } else if let Ok(files) = value.get::<gdk::FileList>() {
            let is_one = |file: &gio::File| {
                file.basename()
                    .is_some_and(|name| is_picture(&name.to_string_lossy()))
            };
            let files = files.files().into_iter().filter(is_one);
            files.map(Source::File).collect()
        } else {
            Vec::new()
        };
        if found.is_empty() {
            return false;
        }
        self.complain("");
        let too_many = found.len() > MOST_PICTURES;
        for source in found.into_iter().take(MOST_PICTURES) {
            self.load(source);
        }
        if too_many {
            self.refuse_more();
        }
        true
    }

    fn refuse_more(&self) {
        self.complain(&format!("Only {MOST_PICTURES} pictures can be sent along"));
    }

    fn load(self: &Rc<Self>, source: Source) {
        // Its place in the row, whichever is ready first.
        let number = self.next.replace(self.next.get() + 1);
        let this = Rc::downgrade(self);
        let done = move |result| {
            if let Some(this) = this.upgrade() {
                this.add(number, result);
            }
        };
        match source {
            Source::Texture(texture) => {
                run_in_background(move || prepare(&texture.save_to_png_bytes()), done);
            }
            Source::File(file) => {
                glib::spawn_future_local(async move {
                    match file.load_contents_future().await {
                        Ok((data, _)) => run_in_background(move || prepare(&data), done),
                        Err(error) => done(Err(Error::new(error.message()))),
                    }
                });
            }
        }
    }

    fn add(self: &Rc<Self>, number: u32, result: Result<(Vec<u8>, gdk::Texture)>) {
        let (data, small) = match result {
            Ok(picture) => picture,
            Err(error) => return self.complain(&error.to_string()),
        };
        if self.pictures.borrow().len() >= MOST_PICTURES {
            return self.refuse_more();
        }
        let mut pictures = self.pictures.borrow_mut();
        pictures.push(Picture {
            number,
            data,
            small,
        });
        pictures.sort_by_key(|picture| picture.number);
        drop(pictures);
        self.show();
    }

    fn remove(self: &Rc<Self>, number: u32) {
        self.pictures
            .borrow_mut()
            .retain(|picture| picture.number != number);
        self.complain("");
        self.show();
    }

    fn show(self: &Rc<Self>) {
        self.shown.remove_all();
        for (place, picture) in self.pictures.borrow().iter().enumerate() {
            let tile = self.build_tile(place + 1, picture);
            self.shown.append(&tile);
        }
        self.shown.set_visible(!self.is_empty());
        self.root
            .set_visible(!self.is_empty() || self.trouble.get_visible());
        (self.on_change)();
    }

    fn build_tile(self: &Rc<Self>, place: usize, picture: &Picture) -> gtk::FlowBoxChild {
        let image = gtk::Picture::builder()
            .paintable(&picture.small)
            .width_request(WIDTH)
            .height_request(HEIGHT)
            .overflow(gtk::Overflow::Hidden)
            .css_classes(["card"])
            .build();
        set_spoken(&image, &format!("Picture {place}"));
        let clamp = adw::Clamp::builder()
            .child(&image)
            .maximum_size(WIDTH)
            .tightening_threshold(WIDTH)
            .build();
        let number = picture.number;
        let remove = icon_button(
            "window-close-symbolic",
            "Remove this picture",
            weakly(&Rc::downgrade(self), move |this| this.remove(number)),
        );
        remove.set_css_classes(&["osd", "circular", "picture-remove"]);
        remove.set_halign(gtk::Align::End);
        remove.set_valign(gtk::Align::Start);
        let tile = gtk::Overlay::builder().child(&clamp).build();
        tile.add_overlay(&remove);
        gtk::FlowBoxChild::builder()
            .child(&tile)
            .focusable(false)
            .build()
    }
}
