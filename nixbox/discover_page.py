"""Discover: find an app in nixpkgs and install it."""

import re
import threading

from gi.repository import Adw, GLib, Gtk

from . import catalog
from .app_dialog import AppDialog, PackageDialog
from .change_dialog import AddDialog
from .install import installed_as
from .widgets import app_tile, clear, hero, label, page_box, paragraph, scrolled, text_button

GITHUB = r"(?:https?://)?(?:www\.)?github\.com/[\w.-]+/[\w.-]+\S*"


class PackageRow(Gtk.ListBoxRow):
    def __init__(self, package, installed):
        super().__init__(activatable=True, selectable=False)
        self.package = package
        self.add_css_class("app-row")
        text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2, hexpand=True, valign=Gtk.Align.CENTER)
        name = Gtk.Box(spacing=8)
        name.append(label(package.name, ["app-name"]))
        name.append(label(package.version, ["dim-label", "numbers", "caption"], valign=Gtk.Align.BASELINE))
        text.append(name)
        text.append(label(package.summary or package.attribute, ["dim-label"]))
        box = Gtk.Box(spacing=12, margin_top=10, margin_bottom=10, margin_start=14, margin_end=14)
        box.append(app_tile(package.name))
        box.append(text)
        if installed:
            box.append(label("Installed", ["dim-label", "caption"]))
        box.append(Gtk.Image(icon_name="go-next-symbolic", css_classes=["dim-label"]))
        self.set_child(box)


class DiscoverPage(Gtk.Box):
    def __init__(self, window):
        super().__init__(orientation=Gtk.Orientation.VERTICAL)
        self.window, self.packages, self.loading, self.timer, self.error = window, None, False, 0, None
        self.entry = Gtk.SearchEntry(placeholder_text="Search nixpkgs, or paste a GitHub link", search_delay=150)
        self.entry.update_property([Gtk.AccessibleProperty.LABEL], ["Search apps"])
        self.entry.connect("search-changed", lambda _entry: self.show())
        self.entry.connect("activate", lambda _entry: self._first())
        self.append(Adw.Clamp(child=self.entry, maximum_size=640, margin_top=14, margin_bottom=4, margin_start=16, margin_end=16))
        self.box = page_box()
        self.port = scrolled(self.box)
        self.port.set_vexpand(True)
        self.append(self.port)

    def open(self):
        if self.packages is None:
            self.load()
        self.entry.grab_focus()

    def refresh(self):
        """Fetch the list again."""
        self.load(catalog.fetch)

    def load(self, get=catalog.load):
        if self.loading:
            return
        self.loading, self.error = True, None
        self.show()

        def work():
            try:
                result = get()
            except Exception as error:  # shown on the page
                result = error
            GLib.idle_add(self._loaded, result)

        threading.Thread(target=work, daemon=True).start()

    def _loaded(self, result):
        self.loading = False
        if isinstance(result, Exception):
            self.error = result
            if self.packages:
                self.window.toast(f"The list of apps could not be refreshed: {result}")
        else:
            self.packages = result
        self.show()

    def show(self):
        clear(self.box)
        self.first = None
        text = self.entry.get_text().strip()
        if re.fullmatch(GITHUB, text):
            self._github(text)
        elif self.packages is None:
            if self.loading:
                self.box.append(hero("Getting the list of apps…", "About 11 MB, once a week. Searching then works on this computer."))
                self.box.append(Adw.Spinner(width_request=32, height_request=32, halign=Gtk.Align.CENTER))
            else:
                self.box.append(hero("Could not get the list of apps", str(self.error or ""), text_button("Try Again", self.load, ["pill"])))
        elif text:
            found = catalog.search(self.packages, text)
            if found:
                self._section(f"{len(found)}{'+' if len(found) == 60 else ''} result{'s' if len(found) != 1 else ''}", found)
            else:
                self.box.append(hero("Nothing found", "Try another word. An app that is not in nixpkgs can be added from its GitHub link: paste it above."))
        else:
            for title, packages in catalog.picks(self.packages).items():
                self._section(title, packages)
            self.box.append(paragraph(f"{len(self.packages):,} packages from nixpkgs. Search to see the others.", ["dim-label", "caption"], margin_start=4))
        self.port.get_vadjustment().set_value(0)

    def _section(self, title, packages):
        section = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        section.append(label(title, ["heading"], margin_start=4))
        listing = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
        for package in packages:
            listing.append(PackageRow(package, installed_as(package)))
        listing.connect("row-activated", lambda _list, row: self._choose(row.package))
        self.first = self.first or packages[0]
        section.append(listing)
        self.box.append(section)

    def _github(self, link):
        self.first = link
        self.box.append(hero("Add from GitHub", "Claude or Codex writes the package. It is built and tried out before anything is installed.",
                             text_button("Continue", self._first, ["pill", "suggested-action"], sensitive=not self.window.busy)))

    def _first(self):
        """Enter opens what is on top."""
        if isinstance(self.first, str):
            if not self.window.busy:
                AddDialog(self.window, self.first).present(self.window)
        elif self.first and self.entry.get_text().strip():
            self._choose(self.first)

    def _choose(self, package):
        app = installed_as(package)
        status = next((status for status in self.window.statuses if status.app is app), None) if app else None
        (AppDialog(self.window, status) if status else PackageDialog(self.window, package)).present(self.window)
