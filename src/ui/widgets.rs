//! Small building blocks shared by the pages.

use adw::prelude::*;
use gtk::pango;

/// One line that ends in … when it is too long.
pub fn label(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .css_classes(classes)
        .ellipsize(pango::EllipsizeMode::End)
        .xalign(0.0)
        .build()
}

/// Text over several lines.
pub fn paragraph(text: &str, classes: &[&str]) -> gtk::Label {
    let shown = label(text, classes);
    shown.set_ellipsize(pango::EllipsizeMode::None);
    shown.set_wrap(true);
    shown.set_wrap_mode(pango::WrapMode::WordChar);
    shown
}

/// The name a screen reader says.
pub fn set_spoken(widget: &impl IsA<gtk::Accessible>, name: &str) {
    widget.update_property(&[gtk::accessible::Property::Label(name)]);
}

pub fn icon_button(icon: &str, tooltip: &str, on_click: impl Fn() + 'static) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .css_classes(["flat", "circular"])
        .build();
    set_spoken(&button, tooltip);
    button.connect_clicked(move |_| on_click());
    button
}

pub fn text_button(text: &str, classes: &[&str], on_click: impl Fn() + 'static) -> gtk::Button {
    let button = gtk::Button::builder()
        .label(text)
        .valign(gtk::Align::Center)
        .css_classes(classes)
        .build();
    button.connect_clicked(move |_| on_click());
    button
}

/// An app's icon on a rounded square, or a stand-in when the theme has none.
pub fn app_tile(icon: &str, terminal: bool, large: bool) -> gtk::CenterBox {
    let tile = gtk::CenterBox::builder()
        .valign(gtk::Align::Center)
        .halign(gtk::Align::Center)
        .css_classes(["app-tile"])
        .build();
    if large {
        tile.add_css_class("app-tile-large");
    }
    let known = !icon.is_empty()
        && gtk::gdk::Display::default()
            .is_some_and(|display| gtk::IconTheme::for_display(&display).has_icon(icon));
    let (name, size) = match (known, terminal) {
        (true, _) => (icon, if large { 52 } else { 32 }),
        (_, true) => (
            "nixbox-utilities-terminal-symbolic",
            if large { 32 } else { 20 },
        ),
        _ => (
            "nixbox-package-x-generic-symbolic",
            if large { 32 } else { 20 },
        ),
    };
    let image = gtk::Image::from_icon_name(name);
    image.set_pixel_size(size);
    tile.set_center_widget(Some(&image));
    tile
}

pub fn scrolled(content: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let clamp = adw::Clamp::builder()
        .child(content)
        .maximum_size(640)
        .build();
    gtk::ScrolledWindow::builder()
        .child(&clamp)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build()
}

pub fn page_box() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(12)
        .margin_bottom(30)
        .margin_start(16)
        .margin_end(16)
        .build()
}

pub fn clear(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

/// A page's title and what is said below it, with buttons beside them.
pub fn hero(title: &str, subtitle: &str, buttons: &[&gtk::Button]) -> gtk::Box {
    let text = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    text.append(&paragraph(title, &["hero-title"]));
    text.append(&paragraph(subtitle, &["dim-label", "numbers"]));
    let row = gtk::Box::builder()
        .spacing(12)
        .margin_top(6)
        .margin_bottom(2)
        .margin_start(4)
        .build();
    row.append(&text);
    for button in buttons {
        row.append(*button);
    }
    row
}

/// How `ProgressRow` looks at one moment.
pub struct Shown<'a> {
    pub text: &'a str,
    /// None while it is not known.
    pub fraction: Option<f64>,
    pub downloading: bool,
    pub paused: bool,
    pub stoppable: bool,
}

impl<'a> Shown<'a> {
    pub fn new(text: &'a str, fraction: Option<f64>) -> Self {
        Self {
            text,
            fraction,
            downloading: false,
            paused: false,
            stoppable: true,
        }
    }
}

/// A bar, a line of text, and pause and cancel buttons.
#[derive(Clone)]
pub struct ProgressRow {
    pub root: gtk::Revealer,
    /// For margins.
    pub row: gtk::Box,
    pub bar: gtk::ProgressBar,
    text: gtk::Label,
    pause: gtk::Button,
    stop: gtk::Button,
}

impl ProgressRow {
    pub fn new(on_pause: impl Fn() + 'static, on_cancel: impl Fn() + 'static) -> Self {
        let bar = gtk::ProgressBar::builder()
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let text = label("", &["caption", "dim-label", "numbers"]);
        text.set_hexpand(true);
        let pause = icon_button("media-playback-pause-symbolic", "Pause", on_pause);
        let stop = icon_button("window-close-symbolic", "Cancel", on_cancel);
        let details = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        details.append(&bar);
        details.append(&text);
        let row = gtk::Box::builder().spacing(6).build();
        row.append(&details);
        row.append(&pause);
        row.append(&stop);
        let root = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .child(&row)
            .build();
        Self {
            root,
            row,
            bar,
            text,
            pause,
            stop,
        }
    }

    pub fn show(&self, now: &Shown) {
        self.root.set_reveal_child(true);
        self.text.set_label(now.text);
        self.text.set_visible(!now.text.is_empty());
        match now.fraction {
            Some(fraction) => self.bar.set_fraction(fraction.min(1.0)),
            None => self.bar.pulse(),
        }
        let (action, icon) = if now.paused {
            ("Resume", "media-playback-start-symbolic")
        } else {
            ("Pause", "media-playback-pause-symbolic")
        };
        self.pause.set_visible(now.downloading);
        self.pause.set_icon_name(icon);
        self.pause.set_tooltip_text(Some(action));
        set_spoken(&self.pause, action);
        self.stop.set_visible(now.stoppable);
    }

    /// Say something else until the next `show`.
    pub fn set_text(&self, text: &str) {
        self.text.set_label(text);
    }

    pub fn hide(&self) {
        self.root.set_reveal_child(false);
    }
}
