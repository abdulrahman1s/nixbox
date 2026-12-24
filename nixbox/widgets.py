"""Small building blocks shared by the pages."""

import gi

gi.require_version("Adw", "1")
gi.require_version("Gtk", "4.0")
from gi.repository import Adw, Gdk, Gtk, Pango  # noqa: E402

MEGABYTE = 1000**2


def label(text="", classes=(), **properties):
    properties.setdefault("ellipsize", Pango.EllipsizeMode.END)
    properties.setdefault("xalign", 0)
    return Gtk.Label(label=text, css_classes=list(classes), **properties)


def paragraph(text, classes=("dim-label",), **properties):
    return label(text, classes, ellipsize=Pango.EllipsizeMode.NONE, wrap=True, wrap_mode=Pango.WrapMode.WORD_CHAR, **properties)


def icon_button(icon, tooltip, handler, classes=("flat", "circular")):
    button = Gtk.Button(icon_name=icon, tooltip_text=tooltip, valign=Gtk.Align.CENTER, css_classes=list(classes))
    button.update_property([Gtk.AccessibleProperty.LABEL], [tooltip])
    button.connect("clicked", handler)
    return button


def text_button(text, handler, classes=(), **properties):
    button = Gtk.Button(label=text, valign=Gtk.Align.CENTER, css_classes=list(classes), **properties)
    button.connect("clicked", lambda _button: handler())
    return button


def app_tile(icon, terminal=False, large=False):
    """An app's icon on a rounded square, or a stand-in when the theme has none."""
    tile = Gtk.CenterBox(valign=Gtk.Align.CENTER, halign=Gtk.Align.CENTER, css_classes=["app-tile", *(["app-tile-large"] if large else [])])
    if icon and Gtk.IconTheme.get_for_display(Gdk.Display.get_default()).has_icon(icon):
        image = Gtk.Image(icon_name=icon, pixel_size=52 if large else 32)
    else:
        image = Gtk.Image(icon_name="nixbox-utilities-terminal-symbolic" if terminal else "nixbox-package-x-generic-symbolic", pixel_size=32 if large else 20)
    tile.set_center_widget(image)
    return tile


def scrolled(box):
    return Gtk.ScrolledWindow(child=Adw.Clamp(child=box, maximum_size=640), hscrollbar_policy=Gtk.PolicyType.NEVER)


def page_box():
    return Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=18, margin_top=12, margin_bottom=30, margin_start=16, margin_end=16)


def clear(box):
    while child := box.get_first_child():
        box.remove(child)


def hero(title, subtitle, *buttons):
    text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4, hexpand=True, valign=Gtk.Align.CENTER)
    text.append(paragraph(title, ["hero-title"]))
    text.append(paragraph(subtitle, ["dim-label", "numbers"]))
    box = Gtk.Box(spacing=12, margin_top=6, margin_bottom=2, margin_start=4)
    box.append(text)
    for button in buttons:
        box.append(button)
    return box


class Progress(Gtk.Revealer):
    """A bar, a line of text, and pause and cancel buttons."""

    def __init__(self, on_pause, on_cancel, **properties):
        super().__init__(transition_type=Gtk.RevealerTransitionType.SLIDE_DOWN)
        self.bar = Gtk.ProgressBar(hexpand=True, valign=Gtk.Align.CENTER)
        self.text = label(classes=["caption", "dim-label", "numbers"], hexpand=True)
        self.pause = icon_button("media-playback-pause-symbolic", "Pause", lambda _button: on_pause())
        self.stop = icon_button("window-close-symbolic", "Cancel", lambda _button: on_cancel())
        details = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, hexpand=True, valign=Gtk.Align.CENTER)
        details.append(self.bar)
        details.append(self.text)
        row = Gtk.Box(spacing=6, **properties)
        for widget in (details, self.pause, self.stop):
            row.append(widget)
        self.set_child(row)

    def show(self, text, fraction=None, downloading=False, paused=False, stoppable=True):
        self.set_reveal_child(True)
        self.text.set_label(text)
        self.text.set_visible(bool(text))
        if fraction is None:
            self.bar.pulse()
        else:
            self.bar.set_fraction(min(1.0, fraction))
        action = "Resume" if paused else "Pause"
        self.pause.set_visible(downloading)
        self.pause.set_icon_name("media-playback-start-symbolic" if paused else "media-playback-pause-symbolic")
        self.pause.set_tooltip_text(action)
        self.pause.update_property([Gtk.AccessibleProperty.LABEL], [action])
        self.stop.set_visible(stoppable)

    def hide(self):
        self.set_reveal_child(False)
