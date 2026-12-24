"""The list of what was updated, added and removed, with Undo."""

from gi.repository import Adw, GLib, Gtk

from . import engine, history, undo
from .change_dialog import ChangeDialog
from .widgets import label, page_box, paragraph, scrolled, text_button

UNDOING = [("finding", "Find what it was before"), ("building", "Check the whole system"), ("installing", "Go back")]
SHOWN = 100


class HistoryDialog(Adw.Dialog):
    def __init__(self, window):
        super().__init__(title="History", content_width=560, content_height=640)
        self.window = window
        box = page_box()
        view = Adw.ToolbarView(content=scrolled(box))
        view.add_top_bar(Adw.HeaderBar())
        self.set_child(view)
        events = history.load(engine.state_path())
        if not events:
            view.set_content(Adw.StatusPage(icon_name="document-open-recent-symbolic", title="Nothing yet",
                                            description="Updates, added and removed apps are listed here from now on."))
            return
        box.append(paragraph("Undoing one app keeps everything you did after it.", margin_start=4))
        listing = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
        box.append(listing)
        done = history.undone(events)
        self.buttons = []
        for event in events[:SHOWN]:
            row = Adw.ActionRow(title=GLib.markup_escape_text(event.title), subtitle=GLib.markup_escape_text(event.detail),
                                title_lines=2, subtitle_lines=3)
            reason = "Undone" if event.time in done else undo.possible(event, window.repo)
            if reason:
                row.add_suffix(label(reason, ["dim-label", "caption"]))
            else:
                button = text_button("Undo…", lambda event=event: self._undo(event), ["flat"], sensitive=not window.busy)
                button.update_property([Gtk.AccessibleProperty.LABEL], [f"Undo: {event.title}"])
                row.add_suffix(button)
                self.buttons.append(button)
            listing.append(row)

    def _undo(self, event):
        self.force_close()
        UndoDialog(self.window, event).begin()


class UndoDialog(ChangeDialog):
    def __init__(self, window, event):
        super().__init__(window, "Undo", UNDOING, 360)
        self.event = event

    def begin(self):
        self.present(self.window)
        self.run(lambda emit, confirm: undo.make(self.event)(self.event, self.window.repo, emit, confirm, privileged=(engine.PKEXEC,),
                                                             control=self.window.new_control()), self._undone)

    def _undone(self, next_boot):
        self.window.toast("Undone. Restart to finish." if next_boot else "Undone.")
        self.window.system.refresh()
        self.close()
