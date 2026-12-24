"""Repair an app that was added from GitHub, or change what it may use."""

import json
import threading

from gi.repository import Adw, Gdk, GLib, Gtk

from . import engine, pictures
from .add import FOLDERS, PRESETS
from .change_dialog import ChangeDialog, WriterRows
from .fix import Fixer
from .sources import ADDED
from .widgets import clear, icon_button, label, paragraph, text_button

FIXING = [("finding", "Read its package"), ("inspecting", "Look inside the app"), ("thinking", "Correct the package"),
          ("trying", "Build it and start it once"), ("building", "Check the whole system"), ("installing", "Install")]
ACCESS_ONLY = [step for step in FIXING if step[0] not in ("inspecting", "thinking")]


class FixDialog(ChangeDialog):
    def __init__(self, window, app):
        super().__init__(window, f"Fix {app.name}", FIXING, 680)
        self.app, self.said, self.pictures = app, "", []
        self.info = json.loads((window.repo / ADDED / app.id / "app.json").read_text())
        self.access = {name: list(self.info[name]) for name in ("presets", "folders")}
        self._form()

    def _form(self):
        clear(self.body)
        self.done, self.updater = False, None
        self.body.append(label("What goes wrong?", ["heading"]))
        self.text = Gtk.TextView(wrap_mode=Gtk.WrapMode.WORD_CHAR, accepts_tab=False, top_margin=10, bottom_margin=10, left_margin=10, right_margin=10)
        self.text.update_property([Gtk.AccessibleProperty.LABEL], ["What goes wrong"])
        self.text.get_buffer().set_text(self.said)
        self.text.get_buffer().connect("changed", lambda _buffer: self._check_form())
        self.text.connect("paste-clipboard", self._paste)
        self.body.append(Gtk.ScrolledWindow(child=self.text, min_content_height=90, css_classes=["card"]))
        drop = Gtk.DropTarget(actions=Gdk.DragAction.COPY)
        drop.set_gtypes([Gdk.FileList, Gdk.Texture])
        drop.connect("drop", lambda _drop, value, _x, _y: self._take(value))
        self.text.add_controller(drop)
        self.shown = Gtk.FlowBox(selection_mode=Gtk.SelectionMode.NONE, column_spacing=8, row_spacing=8, max_children_per_line=pictures.MOST,
                                 halign=Gtk.Align.START)
        self.trouble = paragraph("", ["error", "caption"], visible=False)
        self.body.append(self.shown)
        self.body.append(self.trouble)
        self.body.append(paragraph("Say what you did and what happened, for example: the window opens, but there is no sound. "
                                   "You can paste screenshots here too. The app is started once in the background, and its messages are sent along.", ["dim-label", "caption"]))
        self.writer = WriterRows("Fixed by")
        if self.writer.there:
            self.body.append(self.writer)
        self.switches = {}
        if self.info["kind"] == "gui" and self.info.get("sandbox", True):
            self._access_rows()
        self.fix_button = text_button(f"Fix with {self.writer.now().name}" if self.writer.there else "Fix", self._fix, ["pill", "suggested-action"])
        if self.writer.there:
            self.writer.assistant.connect("notify::selected", lambda *_: self.fix_button.set_label(f"Fix with {self.writer.now().name}"))
        self.save_button = text_button("Save Permissions", self._save, ["pill"], visible=bool(self.switches))
        self._buttons(self.save_button, self.fix_button)
        self._show_pictures()
        self.set_focus(self.text)

    # ── Pictures ─────────────────────────────────────────────

    def _paste(self, text):
        clipboard = text.get_clipboard()
        formats = clipboard.get_formats()
        # Text comes first: spreadsheets and the like add a picture of it.
        if formats.contain_gtype(Gdk.FileList):
            wanted = Gdk.FileList
        elif formats.contain_gtype(Gdk.Texture) and not formats.contain_mime_type("text/plain;charset=utf-8") and not formats.contain_mime_type("text/plain"):
            wanted = Gdk.Texture
        else:
            return
        text.stop_emission_by_name("paste-clipboard")

        def got(_clipboard, result):
            try:
                value = clipboard.read_value_finish(result)
            except GLib.Error:
                self._complain("The clipboard could not be read")
                return
            if not self._take(value):  # other files: their names, as always
                text.get_buffer().paste_clipboard(clipboard, None, True)

        clipboard.read_value_async(wanted, GLib.PRIORITY_DEFAULT, None, got)

    def _take(self, value):
        """Add a picture, or the pictures among files. False when there is none."""
        found = [value]
        if isinstance(value, Gdk.FileList):
            found = [file for file in value.get_files() if pictures.is_picture(file.get_basename() or "")]
        if not found:
            return False
        shown = self.shown

        def work():
            added, trouble = [], ""
            for one in found[:pictures.MOST]:
                try:
                    if isinstance(one, Gdk.Texture):
                        added.append(pictures.packed(Gdk.pixbuf_get_from_texture(one)))
                    else:
                        added.append(pictures.ready(one.load_contents(None)[1]))
                except (GLib.Error, pictures.PictureError) as error:
                    trouble = getattr(error, "message", "") or str(error)
            GLib.idle_add(done, added, trouble)

        def done(added, trouble):
            if shown is not self.shown or self.updater:
                return  # the form is gone meanwhile
            if len(self.pictures) + len(added) > pictures.MOST or len(found) > pictures.MOST:
                trouble = f"Only {pictures.MOST} pictures can be sent along"
            self.pictures = (self.pictures + added)[:pictures.MOST]
            self._show_pictures()
            self._complain(trouble)

        threading.Thread(target=work, daemon=True).start()
        return True

    def _complain(self, trouble):
        self.trouble.set_label(trouble)
        self.trouble.set_visible(bool(trouble))

    def _show_pictures(self):
        clear(self.shown)
        for number, data in enumerate(self.pictures, 1):
            picture = Gtk.Picture(paintable=Gdk.Texture.new_for_pixbuf(pictures.small(data)), width_request=128, height_request=80, overflow=Gtk.Overflow.HIDDEN, css_classes=["card"])
            picture.update_property([Gtk.AccessibleProperty.LABEL], [f"Picture {number}"])
            tile = Gtk.Overlay(child=Adw.Clamp(child=picture, maximum_size=128, tightening_threshold=128))
            remove = icon_button("window-close-symbolic", "Remove this picture", lambda _button, data=data: self._drop_picture(data), ["osd", "circular", "picture-remove"])
            remove.set_halign(Gtk.Align.END)
            remove.set_valign(Gtk.Align.START)
            tile.add_overlay(remove)
            self.shown.append(Gtk.FlowBoxChild(child=tile, focusable=False))
        self.shown.set_visible(bool(self.pictures))
        self._check_form()

    def _drop_picture(self, data):
        self.pictures.remove(data)
        self._complain("")
        self._show_pictures()
        self.text.grab_focus()

    def _access_rows(self):
        group = Adw.ExpanderRow(title="What it may use", subtitle="Change this yourself, without an assistant")
        for kind, name, title, text in [("presets", name, name.capitalize(), text) for name, text in PRESETS.items()] + \
                [("folders", name, f"{name} folder", "read and change your files there") for name in FOLDERS]:
            title = {"gpu": "Graphics card", "x11": "Old-style windows (X11)", "systray": "Tray icon", "mpris": "Media keys", "usb": "USB",
                     "portals": "File chooser", "network": "Internet", "audio": "Sound", "webcam": "Camera"}.get(name, title)
            row = Adw.SwitchRow(title=title, subtitle=text[0].upper() + text[1:], active=name in self.access[kind])
            row.connect("notify::active", lambda *_: self._check_form())
            self.switches[kind, name] = row
            group.add_row(row)
        listing = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
        listing.append(group)
        self.body.append(listing)

    def _chosen(self):
        """The permissions as the switches have them, in the order they were."""
        if not self.switches:
            return {name: list(self.info[name]) for name in ("presets", "folders")}
        chosen = {}
        for kind in ("presets", "folders"):
            on = [name for (of, name), row in self.switches.items() if of == kind and row.get_active()]
            chosen[kind] = [name for name in self.info[kind] if name in on] + [name for name in on if name not in self.info[kind]]
        return chosen

    def _check_form(self):
        text = self.text.get_buffer()
        self.said = text.get_text(text.get_start_iter(), text.get_end_iter(), False).strip()
        self.access = self._chosen()
        self.fix_button.set_sensitive(bool((self.said or self.pictures) and self.writer.there))
        self.save_button.set_sensitive(any(self.access[name] != self.info[name] for name in self.access))

    def _fix(self):
        self._begin(FIXING, self.said, self.writer.chosen(), self.pictures)

    def _save(self):
        self._begin(ACCESS_ONLY, "", None)

    def _begin(self, steps, complaint, assistant, shown=()):
        self.steps_given, access = steps, self.access
        self.run(lambda emit, confirm: Fixer(self.app.id, complaint, access, self.window.repo, emit, confirm, privileged=(engine.PKEXEC,),
                                             control=self.window.new_control(), assistant=assistant, pictures=shown), self._fixed)

    def _after_failure(self):
        return (text_button("Back", self._form, ["pill"]),)

    def _fixed(self, result):
        name, next_boot = result
        self.body.append(paragraph(f"{name} is changed.", ["title-2"], margin_top=6))
        self.body.append(paragraph("Restart the computer to use it." if next_boot else "Close and open it again to use the new version. "
                                   "If it is worse than before, undo it in the History."))
        self._buttons(text_button("Done", self.close, ["pill", "suggested-action"]))
