"""Permissions: which app may use what."""

from gi.repository import Adw, GLib, Gtk

from . import engine, permissions, sources
from .app_dialog import AppDialog
from .widgets import app_tile, clear, hero, label, page_box, scrolled


class PermissionsPage(Gtk.Box):
    def __init__(self, window):
        super().__init__(orientation=Gtk.Orientation.VERTICAL)
        self.window, self.box, self.open_rows = window, page_box(), set()
        port = scrolled(self.box)
        port.set_vexpand(True)
        self.append(port)

    def refresh(self):
        try:
            sources.register(self.window.repo)
        except OSError:
            pass  # what is known already
        clear(self.box)
        having, free = permissions.holders()
        confined = {app for _one, apps in having for app in apps}
        self.box.append(hero("Permissions", f"{len(confined)} app{'s' if len(confined) != 1 else ''} in a sandbox, each with only what is listed here."
                             if confined else "No app runs in a sandbox."))
        for title, sensitive in (("Your privacy", True), ("Everyday use", False)):
            group = [(one, apps) for one, apps in having if one.sensitive == sensitive]
            if group:
                self._section(title, [self._row((one.kind, one.name), one.title, one.text, one.icon, apps) for one, apps in group])
        if free:
            self._section("Without a sandbox", [self._row("free", "Can use everything", "Your files, the camera and the internet, like any program you start yourself",
                                                          "dialog-warning-symbolic", free)])

    def _section(self, title, rows):
        section = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        section.append(label(title, ["heading"], margin_start=4))
        listing = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
        for row in rows:
            listing.append(row)
        section.append(listing)
        self.box.append(section)

    def _row(self, key, title, text, icon, apps):
        names = ", ".join(app.name for app in apps[:4]) + (f" and {len(apps) - 4} more" if len(apps) > 4 else "")
        row = Adw.ExpanderRow(title=GLib.markup_escape_text(title), subtitle=GLib.markup_escape_text(names), expanded=key in self.open_rows, tooltip_text=text or None)
        row.add_prefix(Gtk.Image(icon_name=icon))
        row.add_suffix(label(str(len(apps)), ["dim-label", "numbers"]))
        row.connect("notify::expanded", lambda row, _property: (self.open_rows.add if row.get_expanded() else self.open_rows.discard)(key))
        for app in apps:
            inside = Adw.ActionRow(title=GLib.markup_escape_text(app.name), subtitle=GLib.markup_escape_text(app.summary), activatable=True)
            inside.add_prefix(app_tile(app.icon, not app.gui))
            inside.add_suffix(Gtk.Image(icon_name="go-next-symbolic", css_classes=["dim-label"]))
            inside.connect("activated", lambda _row, app=app: self._open(app))
            row.add_row(inside)
        return row

    def _open(self, app):
        status = next((status for status in self.window.statuses if status.app is app), None) or engine.Status(app, "not installed yet")
        AppDialog(self.window, status).present(self.window)
