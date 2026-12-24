"""The System page: the full NixOS update."""

import subprocess
import threading
import time
from datetime import datetime

from gi.repository import Adw, GLib, GObject, Gtk

from . import cache, engine, github, origins, planning, sizes, system
from .cli import download_figures, human_size, human_time
from .board import DONE, WORKING, Board, legend
from .widgets import Progress, clear, hero, label, page_box, paragraph, scrolled, text_button
from .settings import SETTINGS  # noqa: E402

PHASES = {
    "importing": "Adding the files to Nix…",
    "building": "Building…",
    "installing": "Installing… enter your password if asked",
}
MANY_BUILDS = 400  # settings and small wrappers are always built here
STEPS = (("preparing", "Prepare"), ("downloading", "Download"), ("building", "Build"), ("installing", "Install"))


class Steps(Gtk.Box):
    """Where the update is: Prepare, Download, Build, Install."""

    def __init__(self):
        super().__init__(spacing=8)
        self.steps = []
        for number, (phase, name) in enumerate(STEPS, 1):
            if self.steps:
                self.append(Gtk.Separator(hexpand=True, valign=Gtk.Align.START, margin_top=12))
            mark = Gtk.Label(label=str(number), css_classes=["step"], halign=Gtk.Align.CENTER)
            text = label(name, ["dim-label"], xalign=0.5)
            step = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
            step.append(mark)
            step.append(text)
            self.append(step)
            self.steps.append((phase, number, mark, text))

    def show(self, phase):
        phase = "downloading" if phase == "importing" else phase
        at = [name for name, _ in STEPS].index(phase)
        for index, (_phase, number, mark, text) in enumerate(self.steps):
            mark.set_label("✓" if index < at else str(number))
            mark.set_css_classes(["step", *(["step-done"] if index < at else ["step-now"] if index == at else [])])
            text.set_css_classes(["app-name"] if index == at else ["dim-label"])


def _duration(seconds):
    return f"{int(seconds // 60)} min {int(seconds % 60)} s" if seconds >= 60 else f"{int(seconds)} s"


class Tasks(Gtk.Box):
    """What Prepare consists of: done, running with its numbers, or to come."""

    def __init__(self):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.rows = {}
        for step, title, _share in planning.STEPS:
            mark = Gtk.Stack(valign=Gtk.Align.CENTER, width_request=16, height_request=16)
            mark.add_named(Gtk.Image(icon_name="content-loading-symbolic", css_classes=["dim-label"]), "waiting")
            mark.add_named(Adw.Spinner(), "running")
            mark.add_named(Gtk.Image(icon_name="object-select-symbolic", css_classes=["success"]), "done")
            name, text = label(title), label("", ["dim-label", "numbers"], xalign=1, hexpand=True)
            row = Gtk.Box(spacing=10)
            for widget in (mark, name, text):
                row.append(widget)
            self.append(row)
            self.rows[step] = mark, name, text

    def start(self):
        self.step = None
        for _mark, _name, text in self.rows.values():
            text.set_label("")

    def show(self, step, detail):
        order = list(self.rows)
        for index, (mark, name, text) in enumerate(self.rows.values()):
            state = (index > order.index(step)) - (index < order.index(step))
            if step != self.step:
                mark.set_visible_child_name({-1: "done", 0: "running", 1: "waiting"}[state])
                name.set_css_classes(["app-name"] if state == 0 else ["dim-label"] if state else [])
            if state == 0 and detail:
                text.set_label(detail)
            elif state > 0:
                text.set_label("")
        self.step = step


class UpdateCard(Gtk.Box):
    """The running update: steps, a large percentage, a bar and the board."""

    def __init__(self, window):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=16, css_classes=["card", "update-card"], visible=False)
        self.steps, self.board = Steps(), Board()
        self.percent = label("", ["update-percent", "numbers"])
        self.count = label("", ["dim-label", "numbers"], xalign=1, hexpand=True, valign=Gtk.Align.END)
        numbers = Gtk.Box(spacing=12)
        numbers.append(self.percent)
        numbers.append(self.count)
        self.figures = Gtk.Box(spacing=12, homogeneous=True, visible=False)
        self.values = []
        for _ in range(4):
            value, caption = label("", ["title-4", "numbers"]), label("", ["caption", "dim-label"])
            cell = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
            cell.append(value)
            cell.append(caption)
            self.figures.append(cell)
            self.values.append((caption, value))
        self.progress = Progress(window.toggle_pause, window.cancel)
        self.progress.bar.add_css_class("update-bar")
        self.tasks = Tasks()
        self.now = label("", ["caption", "dim-label"])
        self.legend = legend()
        self.legend.set_halign(Gtk.Align.END)
        self.details = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12, visible=False)
        for widget in (self.board, self.now, self.legend):
            self.details.append(widget)
        for widget in (self.steps, numbers, self.progress, self.tasks, self.figures, self.details):
            self.append(widget)

    def start(self):
        self.board.show([])
        self.details.set_visible(False)
        self.percent.set_label("")
        self.count.set_label("")
        self.tasks.start()
        self.set_visible(True)

    def set_items(self, items):
        self.board.show(items)
        self.details.set_visible(bool(items))
        self.follow()

    def show(self, phase, text, fraction=None, figures=(), **options):
        self.figures.set_visible(bool(figures))
        self.tasks.set_visible(phase == "preparing")
        for (caption, value), (name, content) in zip(self.values, figures):
            caption.set_label(name)
            value.set_label(content)
        self.steps.show(phase)
        self.percent.set_label("" if fraction is None else f"{int(fraction * 100)}%")
        self.progress.show(text, fraction, **options)

    def follow(self):
        """Count the squares and name what is going on."""
        total = len(self.board.pieces)
        self.count.set_label(f"{self.board.done:,} of {total:,} packages" if total else "")
        working = self.board.working
        more = f" and {len(working) - 3} more" if len(working) > 3 else ""
        self.board.refresh()
        self.now.set_label(f"Now: {', '.join(working[:3])}{more}" if working else " ")


def rows(title, entries):
    """A row that opens to a list of (title, text)."""
    row = Adw.ExpanderRow(title=title, use_markup=False)
    for name, text in entries:
        row.add_row(Adw.ActionRow(title=name, subtitle=text, use_markup=False, title_lines=1))
    return row


def web_button(window, url, text="Open"):
    return text_button(text, lambda: Gtk.UriLauncher(uri=url).launch(window, None, None), ["flat"])


class GitHubCard(Gtk.ListBox):
    """New commits, whether CI built them, and what they move."""

    ICONS = {github.READY: ("object-select-symbolic", "success"), github.FAILED: ("dialog-error-symbolic", "error"),
             github.UNCACHED: ("software-update-available-symbolic", "accent"), github.WAITING: ("content-loading-symbolic", "dim-label"),
             github.BUILDING: ("view-refresh-symbolic", "accent")}  # a spinner would redraw for hours

    def __init__(self, window, state, opened=()):
        super().__init__(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
        self.lists = {}
        if state.tip:
            title, text = github.describe(state)
            row = Adw.ActionRow(title=title, subtitle=text, use_markup=False)
            icon, color = self.ICONS[state.cache]
            row.add_prefix(Gtk.Image(icon_name=icon, css_classes=[color]))
            if state.run:
                row.add_suffix(web_button(window, state.run))
            self.append(row)
            self._list("commits", rows(f"{len(state.commits)} new commit{'s' if len(state.commits) != 1 else ''}",
                             [(commit.title, f"{commit.sha[:7]} · {commit.date}") for commit in state.commits[:40]]))
            if state.changes:
                self._list("changes", rows("What Update System brings" if state.ready else "What the newest version brings",
                                 [(change.name, f"{change.old} → {change.new}") for change in state.changes]))
        for name in opened:
            if name in self.lists:
                self.lists[name].set_expanded(True)
        if state.failures:
            times = "last night" if state.failures == 1 else f"{state.failures} times in a row"
            row = Adw.ActionRow(title=f"GitHub's nightly update failed {times}", subtitle="No newer versions arrive until it works again.", use_markup=False)
            row.add_prefix(Gtk.Image(icon_name="dialog-warning-symbolic", css_classes=["warning"]))
            row.add_suffix(web_button(window, state.failure, "See why"))
            self.append(row)
        if state.unpushed:
            row = Adw.ActionRow(title="Your configuration has commits that are not on GitHub",
                                subtitle="Push or rebase them before the next system update.", use_markup=False)
            row.add_prefix(Gtk.Image(icon_name="dialog-warning-symbolic", css_classes=["warning"]))
            self.append(row)


    def _list(self, name, row):
        self.lists[name] = row
        self.append(row)

    def opened(self):
        return [name for name, row in self.lists.items() if row.get_expanded()]


class SystemPage(Gtk.Box):
    def __init__(self, window):
        super().__init__()
        self.window, self.status = window, None
        self.github, self.offline, self.loading, self.poll, self.polls = None, "", False, 0, 0
        self.phase, self.building, self.since = None, (0, 0), 0.0
        self.asking, self.preparing, self.usual = False, (planning.MERGE, 0, ""), None
        self.shown = self.shown_card = None  # what the top was built from
        box = page_box()
        self.top = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=18)
        self.card = UpdateCard(window)
        self.note = paragraph("", margin_start=4, margin_end=4)
        for widget in (self.top, self.card, self.note):
            box.append(widget)
        view = scrolled(box)
        view.set_hexpand(True)
        page = Gtk.Overlay(child=view)
        page.add_overlay(self.card.board.tip)
        self.append(page)

    def refresh(self):
        if self.loading:
            return
        self.loading, repo = True, self.window.repo

        def work():
            try:
                if not SETTINGS.system:  # only what the Security page shows
                    GLib.idle_add(self._loaded, system.status(repo), None, "")
                    return
                waiting, offline = system.prefetched(), ""
                # The last answer is there at once, and is all there is offline.
                found, when = github.remembered(repo, waiting)
                if not self.status:
                    GLib.idle_add(self._recall, system.status(repo, found.ready or found.tip if found else None), found)
                try:
                    found = github.load(repo, waiting)
                except Exception as error:
                    offline = (str(error) or type(error).__name__).rstrip(".")
                    if found:
                        offline += f". This is from {datetime.fromtimestamp(when):%d %B, %H:%M}"
                status = system.status(repo, found.ready or found.tip if found else None)
            except Exception as error:
                status, found, offline = error, None, ""
            GLib.idle_add(self._loaded, status, found, offline)

        threading.Thread(target=work, daemon=True).start()

    def _recall(self, status, found):
        self.github = found
        if not self.phase:
            self._show(status)

    def _loaded(self, status, found, offline):
        before = self.github
        self.loading, self.github, self.offline = False, found, offline
        if found and found.cache == github.READY and before and before.tip == found.tip and before.cache == github.BUILDING:
            self.window.toast("GitHub finished the newest version. It is ready to download.")
        if not self.phase:
            self._show(status)
        if found and found.cache == github.BUILDING and not self.poll:
            self.polls, self.poll = 0, GLib.timeout_add_seconds(60, self._watch)

    def _watch(self):
        """While GitHub builds, look at the cache every minute (it has no
        hourly limit) and at GitHub every ten."""
        if not self.github or self.github.cache != github.BUILDING:
            self.poll = 0
            return GLib.SOURCE_REMOVE
        self.polls += 1
        wanted, whole = self.github.digest, self.polls % 10 == 0

        def work():
            if whole or github.published() == wanted:
                GLib.idle_add(self.refresh)

        threading.Thread(target=work, daemon=True).start()
        return GLib.SOURCE_CONTINUE

    def _show(self, status):
        # Rebuilding would close what is open, so only when something changed.
        content = status, self.github, self.offline, self.github and github.describe(self.github)
        if content == self.shown and self.github:
            self.window.sync_busy()
            return
        opened = self.shown_card.opened() if self.shown_card else ()
        self.shown, self.shown_card = content, None
        clear(self.top)
        self.button = self.newest = None
        if isinstance(status, Exception):
            self.top.append(hero("Could not read the system state", str(status)))
            return
        self.status = status
        self.window.security_news()
        installed = f"Installed: NixOS {status.installed}, packages from {status.installed_date}"
        if status.rev:
            found = self.github
            compile_here = bool(found and found.tip == status.rev and found.cache not in (github.READY, github.UNCACHED))
            self.button = text_button("Update Anyway" if compile_here else "Update System", lambda: self.start(status.rev),
                                      ["pill"] if compile_here else ["pill", "suggested-action"])
            when = f"Prepared {system.age(status.since)}" if status.since else "New on GitHub"
            self.top.append(hero("New version on GitHub" if compile_here else "System update ready", f"{when} · {installed}", self.button))
            if status.summary:
                self.top.append(paragraph(status.summary, [], margin_start=4))
            self.note.set_label("Apps on the Apps page keep their versions; update them there. "
                                "Your configuration stays on the current versions until the update is installed. "
                                "You can pause or cancel before that, or rebuild meanwhile. With the window closed it goes on in the background.")
        else:
            self.top.append(hero("The system is up to date", installed))
            self.note.set_label("")
        if self.github:
            self.shown_card = card = GitHubCard(self.window, self.github, opened)
            if card.get_first_child():
                self.top.append(card)
            self._offer_newest(status)
        if self.offline:
            self.top.append(paragraph(f"GitHub could not be checked: {self.offline}.", margin_start=4))
        elif self.loading and not self.github:
            self.top.append(paragraph("Checking GitHub…", margin_start=4))
        if status.restart:
            row = Gtk.Box(spacing=12, css_classes=["card"])
            row.append(paragraph("Restart to finish the last update.", [], hexpand=True, margin_top=14, margin_bottom=14, margin_start=16))
            row.append(text_button("Restart…", self._restart, margin_end=12))
            self.top.append(row)
        self.window.sync_busy()

    def _offer_newest(self, status):
        """The button installs what is ready; the newest is one click away."""
        found, self.newest = self.github, None
        if not status.rev or not found.tip or status.rev == found.tip:
            return
        row = Gtk.Box(spacing=12)
        row.append(paragraph("Update System installs the newest version that is already built. "
                             "The one after it would have to be partly compiled here.", hexpand=True, margin_start=4))
        self.newest = text_button("Use Newest", lambda: self.start(found.tip), ["flat"])
        row.append(self.newest)
        self.card.bind_property("visible", row, "visible", GObject.BindingFlags.SYNC_CREATE | GObject.BindingFlags.INVERT_BOOLEAN)
        self.top.append(row)

    def set_busy(self, busy):
        for button in (getattr(self, "button", None), getattr(self, "newest", None)):
            if button:
                button.set_sensitive(not busy)

    def _restart(self):
        self.window.dialog("Restart now?", "Save your work first; open apps are closed.", "Restart", destructive=True,
                           on_answer=lambda yes: yes and subprocess.Popen(["systemctl", "reboot"]))

    def start(self, rev=None):
        window = self.window
        updater = system.SystemUpdater(
            window.repo, lambda phase, **details: GLib.idle_add(self._on_progress, phase, details),
            self._ask_install, privileged=(engine.PKEXEC,), control=window.new_control(), agree=self._ask_download, rev=rev or (self.status.rev if self.status else None))
        if window.begin(updater, updater.upgrade, self._finished):
            self.phase, self.building, self.preparing = "preparing", (0, 0), (planning.MERGE, 0, "")
            self.since, self.usual = time.monotonic(), cache.load("prepare")[0]
            self.card.start()
            self.pulse()

    def pulse(self):
        if self.phase:
            self.card.follow()
        done, total = self.building
        if self.phase == "paused":
            self.card.show("building", "Paused. Finished packages are kept.", done / total if total else 0.0, downloading=True, paused=True)
        elif self.phase == "building":
            figures = [("Built", str(done)), ("Remaining", str(total - done)), ("Processor", self.window.cpu_text or "…"),
                       ("Building for", human_time(time.monotonic() - self.since).removesuffix(" left"))] if total else ()
            self.card.show("building", "" if total else PHASES["building"], done / total if total else None,
                           figures=figures, downloading=True)
        elif self.phase == "preparing":
            step, fraction, detail = self.preparing
            self.card.show("preparing", self._prepare_time(), planning.overall(step, fraction))
            self.card.tasks.show(step, detail)
        elif self.phase in PHASES:
            self.card.show(self.phase, PHASES[self.phase], stoppable=self.phase != "installing")

    def _prepare_time(self):
        if self.preparing[0] == planning.LOOKUP:
            return "Finding out where to download each package…"
        if self.asking:
            return "Waiting for your answer"
        usual = f" · {_duration(self.usual)} last time" if isinstance(self.usual, int) else ""
        return f"Working out what changes for {_duration(time.monotonic() - self.since)}{usual}"

    def _on_progress(self, phase, details):
        if phase == "log" or not self.phase:
            return
        if phase == "board":
            self.card.set_items(details["items"])
            self._explain(details["items"])
            return
        if phase == "piece":
            for path in details["paths"]:
                self.card.board.update(path, DONE if details["fraction"] >= 1 else WORKING, details["fraction"])
            return  # pulse() counts them
        if phase == "building" and self.phase != "building":
            self.since = time.monotonic()
        self.phase = phase
        if phase in ("importing", "installing"):
            self.card.board.finish(None if phase == "installing" else False)
            self.card.follow()
        if phase == "preparing":
            if details["step"] == planning.MERGE:
                self.since = time.monotonic()  # also when it starts again
            self.preparing = details["step"], details["fraction"], details["text"]
            self.card.tasks.show(details["step"], details["text"])  # also the last word of a short step
        if phase == "building":
            self.building = (details["done"], details["total"]) if details["total"] or not self.building[1] else self.building
        elif phase == "downloading":
            total = details["total"]
            # The figures below tell the rest.
            text = {"paused": "Paused", "reconnecting": "Connection lost. It goes on by itself once the internet is back."}.get(details["state"], "")
            self.card.show("downloading", text, details["done"] / total if total else None,
                           figures=download_figures(details), downloading=True, paused=details["state"] == "paused")

    def _explain(self, items):
        """Find out which app each square belongs to."""
        def work():
            try:
                data, _system = sizes.load()
                known = origins.Origins(data, {item[0]: item[4].get("needs", ()) for item in items})
                found = {item[0]: known.of(item[0]) for item in items}
            except Exception:
                return  # the squares still tell their name and size
            GLib.idle_add(self.card.board.explain, found)

        threading.Thread(target=work, daemon=True).start()

    def cancelling(self):
        self.card.progress.text.set_label("Cancelling…")

    def _ask_download(self, fetch):
        cache.save("prepare", round(time.monotonic() - self.since))
        size = f"{human_size(fetch.size)} to download" if fetch.size else "Everything is already downloaded"
        builds = f", {fetch.builds} packages and settings to build here" if fetch.builds else ""
        limit = self.window.control.limit
        speed = f"\n\nThe download is limited to {human_size(limit)}/s." if fetch.size and limit else ""
        hours = "" if fetch.builds < MANY_BUILDS else "\n\nThat many can take hours, because GitHub has not built this version yet. " \
            "If you wait until it has, your computer only downloads."
        self.asking = True
        try:
            return self.window.ask("Start the system update?", f"{size}{builds}.{hours}{speed}", "Download" if fetch.size else "Build")
        finally:
            self.asking = False

    def _ask_install(self, plan):
        notes = []
        if plan.next_boot:
            notes.append("The NVIDIA driver changes, so the update takes effect after a restart.")
        elif plan.restart:
            notes.append("It includes a new kernel, so restart afterwards.")
        count = len(plan.changes)
        notes.append(f"{count} package{'s' if count != 1 else ''} change.")
        return self.window.ask("Install the system update?", "\n\n".join(notes), "Install", details=("Changes", "\n".join(plan.changes)))

    def _finished(self, result):
        self.phase = None
        self.card.set_visible(False)
        if isinstance(result, engine.Cancelled):
            self.window.toast("Cancelled. Your configuration was not changed, and the download continues next time.")
        elif isinstance(result, Exception):
            self.window.show_error(result)
        else:
            self.window.toast("System updated. Restart to finish." if result.next_boot or result.restart else "System updated.")
        self.refresh()
