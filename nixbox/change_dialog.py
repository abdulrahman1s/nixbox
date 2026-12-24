"""The dialogs that add an app from GitHub and remove an installed one."""

import re
import threading
import time

from gi.repository import Adw, Gdk, GLib, Gtk

from . import ai, cleanup, engine
from .add import Adder
from .clean_page import cleaning
from .cli import describe_download, human_size
from .highlight import Painter
from .remove import Remover
from .widgets import Progress, clear, label, page_box, paragraph, text_button

ADDING = [("finding", "Find the release"), ("downloading", "Download it"), ("inspecting", "Look inside"),
          ("thinking", "Write the package"), ("trying", "Build it and start it once"), ("building", "Check the whole system"),
          ("installing", "Install")]
REMOVING = [("finding", "Find it in your configuration"), ("proving", "Edit a copy and check nothing else changes"),
            ("building", "Check the whole system"), ("installing", "Remove it")]


class Steps(Gtk.Box):
    """A list of steps; the running one has a spinner and a line of text."""

    def __init__(self, steps):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=14)
        self.rows, self.names, self.at = {}, [name for name, _title in steps], None
        for name, title in steps:
            mark = Gtk.Stack(valign=Gtk.Align.START, width_request=20, height_request=20)
            mark.add_named(Gtk.Box(css_classes=["step-dot"], halign=Gtk.Align.CENTER, valign=Gtk.Align.CENTER), "waiting")
            mark.add_named(Adw.Spinner(), "running")
            mark.add_named(Gtk.Image(icon_name="object-select-symbolic", css_classes=["success"]), "done")
            mark.add_named(Gtk.Image(icon_name="dialog-error-symbolic", css_classes=["error"]), "failed")
            text, note = label(title, hexpand=True), paragraph("", ["dim-label", "caption", "numbers"], visible=False)
            bar = Gtk.ProgressBar(visible=False, margin_top=4)
            box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2, hexpand=True)
            for widget in (text, note, bar):
                box.append(widget)
            row = Gtk.Box(spacing=12)
            row.append(mark)
            row.append(box)
            self.append(row)
            self.rows[name] = mark, text, note, bar

    def go(self, name, note="", fraction=None):
        if name not in self.rows:
            return
        self.at = name
        place = self.names.index(name)
        for number, (mark, text, line, bar) in enumerate(self.rows.values()):
            mark.set_visible_child_name("done" if number < place else "running" if number == place else "waiting")
            text.set_css_classes(["app-name"] if number == place else [] if number < place else ["dim-label"])
            line.set_visible(number == place and bool(note))
            bar.set_visible(number == place and fraction is not None)
        _mark, _text, line, bar = self.rows[name]
        line.set_label(note)
        if fraction is not None:
            bar.set_fraction(min(1.0, fraction))

    def end(self, worked):
        if worked:
            for mark, _text, line, bar in self.rows.values():
                mark.set_visible_child_name("done")
                line.set_visible(False)
                bar.set_visible(False)
        elif self.at:
            self.rows[self.at][0].set_visible_child_name("failed")


class Thoughts(Gtk.Box):
    """What the assistant thinks and writes, as it happens."""

    def __init__(self):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=6, visible=False)
        self.heading = label("", ["heading"], margin_start=4)
        self.view = Gtk.TextView(editable=False, cursor_visible=False, wrap_mode=Gtk.WrapMode.WORD_CHAR,
                                 top_margin=10, bottom_margin=10, left_margin=12, right_margin=12)
        self.text, self.part = self.view.get_buffer(), None
        self.tags = {"thinking": None, "answer": self.text.create_tag(None, family="monospace", scale=0.88, wrap_mode=Gtk.WrapMode.NONE),
                     "title": self.text.create_tag(None, weight=700, scale=0.9), "problem": self.text.create_tag(None, family="monospace", scale=0.88)}
        self.painter, self.start, self.code, self.waiting = Painter(self.text, Adw.StyleManager.get_default().get_dark()), 0, "", 0
        self.port = Gtk.ScrolledWindow(child=self.view, height_request=250, css_classes=["card"], overlay_scrolling=False)
        # Follow the text, until the user scrolls up to read; at the end again, go on.
        # Only the wheel, a touchpad or the bar count: laying out text moves it too.
        self.follow, self.place = True, self.port.get_vadjustment()
        wheel = Gtk.EventControllerScroll(flags=Gtk.EventControllerScrollFlags.VERTICAL, propagation_phase=Gtk.PropagationPhase.CAPTURE)
        wheel.connect("scroll", lambda _wheel, _dx, dy: self.hold() if dy < 0 else False)
        self.port.add_controller(wheel)
        press = Gtk.GestureClick(propagation_phase=Gtk.PropagationPhase.CAPTURE)
        press.connect("pressed", lambda *_: self.hold())
        self.port.get_vscrollbar().add_controller(press)
        self.place.connect("changed", lambda place: self.follow and place.set_value(place.get_upper()))
        self.place.connect("value-changed", self._moved)
        self.append(self.heading)
        self.append(self.port)

    def hold(self):
        self.follow = False
        return False  # the scrolling itself still happens

    def _moved(self, place):
        if place.get_value() >= place.get_upper() - place.get_page_size() - 5:
            self.follow = True

    def _put(self, text, tag):
        self.text.insert_with_tags(self.text.get_end_iter(), text, *([tag] if tag else []))

    def add(self, name, part, text):
        self.set_visible(True)
        if part != self.part:
            self._paint()
            self.part = part
            title = {"thinking": f"{name} thinks", "answer": f"{name} writes", "problem": "That did not work"}[part]
            self._put(("\n\n" if self.text.get_char_count() else "") + title + "\n", self.tags["title"])
            text = text.lstrip("\n")
            self.start, self.code = self.text.get_char_count(), ""
        self._put(text, self.tags[part])
        if part != "thinking":
            self.code += text
            self.waiting = self.waiting or GLib.timeout_add(80, self._paint)

    def _paint(self):
        """Colour the current answer; what is written next can change it."""
        if self.waiting:
            GLib.source_remove(self.waiting)
            self.waiting = 0
            self.painter.paint(self.start, self.code, "error" if self.part == "problem" else "code")
        return GLib.SOURCE_REMOVE


class ChangeDialog(Adw.Dialog):
    """Runs a Changer and shows its steps. Closing it cancels."""

    only_asks = False  # what runs now changes nothing

    def __init__(self, window, title, steps, height):
        super().__init__(title=title, content_width=580, content_height=height)
        self.window, self.steps_given, self.updater, self.done = window, steps, None, False
        self.clock = 0
        self.body = page_box()
        self.body.set_margin_start(24)
        self.body.set_margin_end(24)
        self.port = Gtk.ScrolledWindow(child=self.body, hscrollbar_policy=Gtk.PolicyType.NEVER, vexpand=True)
        self.actions = Gtk.Box(spacing=10, halign=Gtk.Align.CENTER, margin_top=10, margin_bottom=14)
        view = Adw.ToolbarView(content=self.port)
        view.add_top_bar(Adw.HeaderBar())
        view.add_bottom_bar(self.actions)
        self.set_child(view)
        self.connect("close-attempt", lambda _dialog: self.cancel())

    def run(self, make, on_done):
        """`make(emit, confirm)` gives the Changer."""
        self.on_done, self.progress = on_done, Steps(self.steps_given)
        clear(self.body)
        self.thoughts, self.note = Thoughts(), ""
        self.body.append(self.progress)
        self.body.append(self.thoughts)
        self._buttons(text_button("Cancel", self.cancel, ["pill"]))
        self.updater = make(lambda phase, **details: GLib.idle_add(self._on_progress, phase, details), self._confirm)
        if not self.window.begin(self.updater, self.updater.run, self._finished):
            self.updater = None
            self._message("Something else is running", "Wait until the current update is finished, then try again.")
            return
        self.set_can_close(False)
        self.progress.go(self.steps_given[0][0])

    def _buttons(self, *buttons):
        clear(self.actions)
        for button in buttons:
            self.actions.append(button)

    def _confirm(self, proposal):
        return self.window.ask(proposal.heading, proposal.text, proposal.action, details=proposal.details)

    def _on_progress(self, phase, details):
        if self.done:
            return
        chosen = getattr(self.updater, "assistant", None)
        assistant = chosen.name if chosen else ""
        if phase == "ai":
            self.thoughts.heading.set_label(f"What {assistant} is doing")
            self.thoughts.add(assistant, details["part"], details["text"])
            return
        self._stop_clock()
        if phase == "downloading":
            total = details["total"]
            self.progress.go(phase, describe_download(details), details["done"] / total if total else None)
        elif phase == "found":
            self.progress.go("finding", f"Found {details['name']}")
        elif phase == "thinking":
            attempt = details.get("attempt", 1)
            self.note = f"{assistant} is writing it" if attempt == 1 else \
                f"The last try did not work, so {assistant} is correcting it (try {attempt} of {details['attempts']})"
            if "thinking" not in self.progress.rows:
                self.note = f"{assistant} is working out the edit"
            self.note = details.get("note", self.note)
            self.since = time.monotonic()
            self._tick()
            self.clock = GLib.timeout_add_seconds(1, self._tick)
        elif phase == "proving":
            self.progress.go("proving" if "proving" in self.progress.rows else "building", "Making sure no other app is affected…")
        elif phase == "asking":
            self.progress.go("building", "Waiting for your answer")
        elif phase == "installing":
            self._buttons()
            self.progress.go(phase, "Enter your password if asked")
        elif phase == "trying":
            self.progress.go(phase, "It runs in its sandbox on a hidden screen, so nothing opens here.")
        elif phase in ("finding", "inspecting", "building"):
            self.progress.go(phase)

    def _tick(self):
        """Show that a silent assistant is still at it."""
        seconds = int(time.monotonic() - self.since)
        self.progress.go("thinking" if "thinking" in self.progress.rows else "proving", f"{self.note} · {seconds // 60}:{seconds % 60:02}")
        return GLib.SOURCE_CONTINUE

    def _stop_clock(self):
        if self.clock:
            GLib.source_remove(self.clock)
            self.clock = 0

    def cancel(self):
        if not self.updater or self.done:
            self.set_can_close(True)
            self.close()
        elif self.updater.cancel():
            self.window._drop_question()
            self._buttons(label("Cancelling…", ["dim-label"]))
        else:
            self.window.toast("Too late to cancel, it is being installed.")

    def _finished(self, result):
        self.done = True
        self._stop_clock()
        self.set_can_close(True)
        if isinstance(result, engine.Cancelled):
            self.close()
            self.window.toast("Cancelled. Nothing was changed.")
            return
        if isinstance(result, Exception):
            self.progress.end(False)
            known = isinstance(result, engine.UpdateError)
            self.body.append(paragraph(str(result) or type(result).__name__, []))
            if known and result.details:
                self.body.append(self.window._details("Details", result.details))
            self._buttons(*self._after_failure(), text_button("Close", self.close, ["pill"]))
        else:
            self.progress.end(True)
            self.on_done(result)
        if not self.only_asks and (not isinstance(result, Exception) or "Installed" in str(result)):
            self.window.changed_apps()

    def _after_failure(self):
        return ()

    def _message(self, title, text):
        clear(self.body)
        self.body.append(paragraph(title, ["title-2"]))
        self.body.append(paragraph(text))
        self._buttons(text_button("Close", self.close, ["pill"]))


class WriterRows(Gtk.ListBox):
    """Which assistant writes, with which model and effort. The choice is kept
    for the next time."""

    def __init__(self, title="Written by"):
        super().__init__(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
        self.there, saved = ai.available(), engine.load_choice()
        self.assistant = Adw.ComboRow(title=title, subtitle="Uses your own account and its limits",
                                      model=Gtk.StringList.new([ai.NAMES[name] for name in self.there]))
        self.model, self.effort = Adw.ComboRow(title="Model"), Adw.ComboRow(title="Effort")
        for row in (self.assistant, self.model, self.effort):
            self.append(row)
        if not saved:
            return
        self.assistant.set_selected(self.there.index(saved.assistant))
        self._fill_models(saved)
        self.assistant.connect("notify::selected", lambda *_: self._fill_models(engine.load_choice(self.there[self.assistant.get_selected()])))
        self.model.connect("notify::selected", lambda *_: self._fill_efforts(self.efforts[self.effort.get_selected()]))
        self.effort.connect("notify::selected", lambda *_: self._explain())

    def _fill_models(self, chosen):
        self.filling = True  # the rows change one after another
        known = ai.models(chosen.assistant)
        self.models, self.titles = ["", *known], {model: title for model, (title, _efforts) in known.items()}
        self.model.set_model(Gtk.StringList.new(["Automatic", *self.titles.values()]))
        self.model.set_selected(self.models.index(chosen.model))
        self.filling = False
        self._fill_efforts(chosen.effort)

    def _fill_efforts(self, effort):
        if self.filling:
            return
        self.filling = True
        self.efforts = ["", *ai.efforts(self.there[self.assistant.get_selected()], self.models[self.model.get_selected()])]
        self.effort.set_model(Gtk.StringList.new(["Automatic", *(ai.EFFORTS[name] for name in self.efforts[1:])]))
        self.effort.set_selected(self.efforts.index(effort) if effort in self.efforts else 0)
        self.filling = False
        self._explain()

    def _explain(self):
        if self.filling:
            return
        now, claude = self.now(), self.there[self.assistant.get_selected()] == "claude"
        self.model.set_subtitle("" if now.model else f"{self.titles['sonnet']}, then {self.titles['opus']} if that does not work" if claude else
                                "The one Codex recommends" + (f", {self.titles[self.models[1]]}" if self.titles else ""))
        self.effort.set_subtitle("More effort is slower and uses more of your limit" if now.effort else
                                 "The usual one of the model" if claude else "High, then extra high if that does not work")

    def now(self):
        return ai.Choice(self.there[self.assistant.get_selected()], self.models[self.model.get_selected()], self.efforts[self.effort.get_selected()])

    def chosen(self):
        chosen = self.now()
        try:
            engine.save_choice(chosen)
        except OSError:
            pass  # only the default for the next time
        return chosen


class AddDialog(ChangeDialog):
    def __init__(self, window, link=""):
        super().__init__(window, "Add an App", ADDING, 680)
        self.link, self.sandbox = link, True
        self._form()

    def _form(self):
        clear(self.body)
        self.done, self.updater = False, None
        self.body.append(paragraph("Paste the link of a GitHub project. Its newest Linux release is downloaded, packaged and tried out "
                                   "before anything is installed.", []))
        self.entry = Adw.EntryRow(title="GitHub link", text=self.link, activates_default=False)
        self.entry.connect("changed", lambda _row: self._check_link())
        self.entry.connect("entry-activated", lambda _row: self._start())
        listing = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
        listing.append(self.entry)
        self.confined = Adw.SwitchRow(title="Sandbox", subtitle="Without it, an app with a window can read all your files", active=self.sandbox)
        listing.append(self.confined)
        self.body.append(listing)
        self.writer = WriterRows()
        if self.writer.there:
            self.body.append(self.writer)
        self.body.append(paragraph("In the sandbox, you see what they may use before you agree. "
                                   "Terminal programs are not sandboxed. Only add projects you trust." if self.writer.there else
                                   "This needs Claude Code or Codex to write the package, and neither is installed.", ["dim-label", "caption"]))
        self.go_button = text_button("Add", self._start, ["pill", "suggested-action"])
        self._buttons(self.go_button)
        self._check_link()
        if not self.link:
            Gdk.Display.get_default().get_clipboard().read_text_async(None, self._pasted)
        self.set_focus(self.entry)

    def _pasted(self, clipboard, result):
        """Fill in a GitHub link that was just copied."""
        try:
            text = (clipboard.read_text_finish(result) or "").strip()
        except GLib.Error:
            return
        if not self.entry.get_text() and re.fullmatch(r"https://github\.com/[\w.-]+/[\w.-]+(/\S*)?", text):
            self.entry.set_text(text)

    def _check_link(self):
        self.go_button.set_sensitive(bool(self.writer.there and re.search(r"[\w.-]+/[\w.-]+", self.entry.get_text())))

    def _start(self):
        if not self.go_button.get_sensitive():
            return
        self.link, self.sandbox, assistant = self.entry.get_text().strip(), self.confined.get_active(), self.writer.chosen()
        self.run(lambda emit, confirm: Adder(self.link, self.window.repo, emit, confirm, sandbox=self.sandbox, privileged=(engine.PKEXEC,),
                                             control=self.window.new_control(), assistant=assistant), self._added)

    def _after_failure(self):
        return (text_button("Try Again", self._form, ["pill", "suggested-action"]),)

    def _added(self, result):
        name, command, next_boot = result
        self.body.append(paragraph(f"{name} is installed.", ["title-2"], margin_top=6))
        how = f"Type {command} in a terminal to use it." if command else "Open it from the app launcher."
        self.body.append(paragraph(("Restart the computer first. " if next_boot else "") + how + " Updates for it appear on the Apps page."))
        self._buttons(text_button("Done", self.close, ["pill", "suggested-action"]))


class RemoveDialog(ChangeDialog):
    def __init__(self, window, name, path):
        super().__init__(window, f"Remove {name}", REMOVING, 420)
        self.name, self.path = name, path

    def begin(self):
        self.present(self.window)
        self.run(lambda emit, confirm: Remover(self.name, self.path, self.window.repo, emit, confirm, privileged=(engine.PKEXEC,),
                                               control=self.window.new_control(), assistant=engine.load_choice()), self._removed)

    def _removed(self, result):
        """What is left to do: its settings, and its space."""
        clear(self.body)
        self.set_content_height(600 if result.folders else 420)
        self.body.append(paragraph(f"{result.name} is removed", ["title-2"], margin_top=6))
        self._buttons(text_button("Done", self.close, ["pill", "suggested-action"]))
        self.checks = {}
        if result.folders:
            self.files = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
            self.body.append(self.files)
            self._show_folders(result.folders)
        self.space = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.body.append(self.space)
        if sum(result.paths.values()) < 1_000_000:
            return
        self.space.append(paragraph("Checking its space…"))

        def work():
            try:
                found = cleanup.holding(result.paths)
            except Exception:
                found = None
            GLib.idle_add(self._show_space, found)

        threading.Thread(target=work, daemon=True).start()

    def _show_folders(self, folders):
        clear(self.files)
        self.files.append(label("Its settings and files", ["heading"], margin_start=4))
        self.files.append(paragraph("They are kept in case you install it again. Pick what to delete.", margin_start=4))
        listing = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
        delete = text_button("Delete Selected…", self._ask_delete, ["destructive-action"], halign=Gtk.Align.START, sensitive=False)
        for folder, size in folders:
            check = Gtk.CheckButton(valign=Gtk.Align.CENTER)
            check.connect("toggled", lambda _check: delete.set_sensitive(any(check.get_active() for check, _size in self.checks.values())))
            row = Adw.ActionRow(title=GLib.markup_escape_text(f"~/{folder.relative_to(engine.Path.home())}"), subtitle=human_size(size) or "Empty",
                                activatable_widget=check)
            row.add_prefix(check)
            listing.append(row)
            self.checks[folder] = check, size
        self.files.append(listing)
        self.files.append(delete)

    def _ask_delete(self):
        chosen = [folder for folder, (check, _size) in self.checks.items() if check.get_active()]
        names = "\n".join(f"~/{folder.relative_to(engine.Path.home())}" for folder in chosen)
        self.window.dialog("Delete these files?", f"{names}\n\nThis cannot be undone.", "Delete", destructive=True,
                           on_answer=lambda yes: yes and self._delete(chosen))

    def _delete(self, chosen):
        def work():
            try:
                cleanup.delete_folders(chosen)
                error = None
            except OSError as problem:
                error = problem
            GLib.idle_add(done, error)

        def done(error):
            left = [(folder, size) for folder, (_check, size) in self.checks.items() if folder not in chosen]
            self.checks = {}
            if error:
                clear(self.files)
                self.files.append(paragraph(f"Not everything could be deleted: {error}", ["error"]))
            elif left:
                self._show_folders(left)
            else:
                clear(self.files)
                self.files.append(paragraph("Its settings and files are deleted.", margin_start=4))

        threading.Thread(target=work).start()

    def _show_space(self, found):
        clear(self.space)
        if not found:
            return
        item, running = found
        size = human_size(item.size)
        self.space.append(label("Its space", ["heading"], margin_start=4))
        if running:
            self.space.append(paragraph(f"The system you started today still contains it. Restart the computer, then clean “Removed apps” on the "
                                        f"Clean Up page to get {size} back.", margin_start=4))
            return
        count = len(item.targets)
        item.warning = ((f"This deletes the {count} older system version{'s' if count != 1 else ''} that still contain{'s' if count == 1 else ''} it, so you can no "
                         "longer go back to them or undo the removal. " if count else "") + "It also deletes every other unused Nix package.")
        self.space.append(paragraph(f"{size} is still on the disk, " + (f"kept by {count} older system version{'s' if count != 1 else ''}." if count
                                                                        else "but nothing uses it any more."), margin_start=4))
        self.free = text_button(f"Free {size}…", lambda: self.window.dialog("Free the space now?", item.warning, "Free Space", destructive=True,
                                                                             on_answer=lambda yes: yes and self._clean(item)), halign=Gtk.Align.START)
        self.space.append(self.free)

    def _clean(self, item):
        if self.window.busy:
            self.window.toast("Wait until the current task is finished.")
            return
        self.window.cleaning = True
        self.window.sync_busy()
        self.set_can_close(False)
        self._buttons()
        clear(self.space)
        self.job, progress = cleanup.Job(), Progress(None, lambda: self.job.stop())
        self.space.append(progress)

        def pulse():
            text, fraction, stoppable = cleaning(self.job)
            progress.show(text, fraction, stoppable=stoppable)
            return GLib.SOURCE_CONTINUE

        pulse()
        timer = GLib.timeout_add(200, pulse)

        def done(result):
            GLib.source_remove(timer)
            self.window.cleaning = False
            self.window.sync_busy()
            self.window.clean.loaded = False
            self.set_can_close(True)
            self._buttons(text_button("Done", self.close, ["pill", "suggested-action"]))
            clear(self.space)
            self.space.append(paragraph(f"The space could not be freed: {result}" if isinstance(result, Exception) else
                                        "Nothing was cleaned. You can do it later on the Clean Up page." if result is None else
                                        f"{human_size(result) or 'Nothing'} freed.", margin_start=4))

        def work():
            try:
                result = cleanup.clean(item, self.job)
            except Exception as error:
                result = error
            GLib.idle_add(done, result)

        threading.Thread(target=work).start()
