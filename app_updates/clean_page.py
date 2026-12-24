"""The Clean Up page."""

import shutil
import threading

from gi.repository import GLib, Gtk, Pango

from . import cleanup
from .cli import human_size
from .widgets import Progress, clear, hero, label, page_box, paragraph, scrolled, text_button


def cleaning(job):
    """(text, fraction, whether it can be stopped) of a running cleanup."""
    if job.stopped:
        return "Stopping…", None, False
    if job.phase != "deleting":
        return {"password": "Waiting for your password…", "searching": "Finding what is unused…",
                "folders": "Deleting files…"}[job.phase], None, job.phase == "searching"
    parts = [f"{job.deleted:,} of {job.total:,} packages" if job.total else f"{job.deleted:,} packages deleted"]
    if job.freed:
        parts.append(f"{human_size(job.freed)} freed")
    if job.total and job.deleted >= job.total:
        parts.append("finishing…")
    elif job.seconds_left is not None:
        minutes = round(job.seconds_left / 60)
        parts.append(f"about {minutes} minute{'s' if minutes != 1 else ''} left" if minutes else "less than a minute left")
    return " · ".join(parts), job.deleted / job.total if job.total else None, True


class CleaningPage(Gtk.Box):
    """A page that looks for something to delete, and deletes it."""
    looking = ("Looking for things to clean…", "This takes a few seconds")

    def __init__(self, window):
        super().__init__(orientation=Gtk.Orientation.VERTICAL)
        self.window, self.working, self.loaded = window, False, False
        self.items, self.asked = None, 0  # the answer shown; number of the last question
        self.box = page_box()
        view = scrolled(self.box)
        view.set_vexpand(True)
        self.append(view)

    def find(self):
        """What the page shows. Runs on its own thread."""
        raise NotImplementedError

    def show_items(self, items):
        raise NotImplementedError

    def refresh(self):
        self.loaded = True
        if self.working:
            return
        self.asked += 1
        asked = self.asked
        if not self.items:
            clear(self.box)
            self.box.append(hero(*self.looking))

        def work():
            try:
                items = self.find()
            except Exception as error:
                items = error
            GLib.idle_add(self._found, asked, items)

        threading.Thread(target=work, daemon=True).start()

    def _found(self, asked, items):
        # A cleanup that started meanwhile makes the answer an old one.
        if asked != self.asked or self.working or items == self.items:
            return
        failed = isinstance(items, Exception)
        self.items = None if failed else items
        clear(self.box)
        if failed:
            self.box.append(hero("Could not check the disk", str(items)))
        else:
            self.show_items(items)
            self.window.sync_busy()

    def clean(self, item, heading):
        if self.window.busy or self.working:
            return
        self.window.cleaning = self.working = True
        self.window.sync_busy()
        self.items = None
        clear(self.box)
        self.box.append(hero(heading, "Stopping keeps what is already freed. You can close the window; it goes on in the background."))
        self.job = cleanup.Job(item.count)
        self.progress = Progress(None, self._stop)
        self.box.append(self.progress)
        self._pulse()
        self.timer = GLib.timeout_add(200, self._pulse)

        def work():
            try:
                result = cleanup.clean(item, self.job)
            except Exception as error:
                result = error
            GLib.idle_add(self._cleaned, result)

        threading.Thread(target=work).start()

    def _stop(self):
        self.job.stop()
        self._pulse()

    def _pulse(self):
        text, fraction, stoppable = cleaning(self.job)
        self.progress.show(text, fraction, stoppable=stoppable)
        return GLib.SOURCE_CONTINUE

    def _cleaned(self, result):
        GLib.source_remove(self.timer)
        self.window.cleaning = self.working = False
        self.window.sync_busy()
        if isinstance(result, Exception):
            self.window.show_error(result, "Cleaning failed")
        elif result is None:
            self.window.toast("Cancelled. Nothing was cleaned.")
        else:
            self.window.toast(f"{'Stopped. ' if self.job.stopped else ''}{human_size(result) or 'Nothing'} freed.")
        self.window.leave()
        self.refresh()


class CleanPage(CleaningPage):
    def __init__(self, window):
        super().__init__(window)
        self.buttons = []

    def find(self):
        return cleanup.survey()

    def show_items(self, items):
        self.buttons = []
        disk = shutil.disk_usage("/nix")
        # Old versions can be what holds the removed apps: count that space once.
        held = max((item.size or 0 for item in items if item.id in ("holding", "generations")), default=0)
        total = held + sum(item.size or 0 for item in items if item.id not in ("holding", "generations"))
        found = f"Up to {human_size(total)} can be cleaned" if total else "Nothing to clean"
        self.box.append(hero(found, f"{human_size(disk.free)} free of {human_size(disk.total)}"))
        bar = Gtk.LevelBar(min_value=0, max_value=1, value=disk.used / disk.total)
        bar.update_property([Gtk.AccessibleProperty.LABEL], ["Used disk space"])
        self.box.append(bar)
        listing = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
        for item in items:
            listing.append(self._row(item))
        self.box.append(listing)
        self.box.append(paragraph("Sizes are before disk compression, so less space may come free.", margin_start=4))

    def _row(self, item):
        text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2, hexpand=True, valign=Gtk.Align.CENTER)
        text.append(label(item.title, ["app-name"]))
        text.append(paragraph(item.about))
        if item.detail and not item.empty:
            text.append(paragraph(item.detail, ["caption", "dim-label", "numbers"]))
        box = Gtk.Box(spacing=12, margin_top=12, margin_bottom=12, margin_start=14, margin_end=14)
        box.append(text)
        if item.empty:
            box.append(label("Clean", ["dim-label"]))
        elif item.later:
            box.append(label(human_size(item.size), ["app-name", "numbers"], ellipsize=Pango.EllipsizeMode.NONE))
            box.append(label(item.later, ["dim-label"], tooltip_text="The system that is running now still contains it"))
        else:
            if item.size:
                box.append(label(human_size(item.size), ["app-name", "numbers"], ellipsize=Pango.EllipsizeMode.NONE))
            button = text_button("Clean…", lambda: self._confirm(item))
            button.update_property([Gtk.AccessibleProperty.LABEL], [f"Clean {item.title}"])
            self.buttons.append(button)
            box.append(button)
        return Gtk.ListBoxRow(child=box, activatable=False, selectable=False)

    def set_busy(self, busy):
        for button in self.buttons:
            button.set_sensitive(not busy)

    def _confirm(self, item):
        name = item.title if item.id in ("nix-cache", "own") else item.title[0].lower() + item.title[1:]
        heading = f"Cleaning {name}"
        self.window.dialog(f"Clean {item.title.lower().replace('nix', 'Nix').replace('app updates', 'App Updates')}?", item.warning,
                           "Clean", destructive=True, on_answer=lambda yes: yes and self.clean(item, heading))
