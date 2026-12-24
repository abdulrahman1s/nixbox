"""The Nixbox window (GTK 4, libadwaita)."""

import os
import re
import signal
import threading
from datetime import datetime
from pathlib import Path

import gi

gi.require_version("Adw", "1")
gi.require_version("Gtk", "4.0")
from gi.repository import Adw, Gdk, Gio, GLib, GObject, Gtk, Pango  # noqa: E402

from . import engine, highlight, notes, usage  # noqa: E402
from .app_dialog import AppDialog  # noqa: E402
from .clean_page import CleanPage  # noqa: E402
from .discover_page import DiscoverPage  # noqa: E402
from .generations_page import GenerationsPage  # noqa: E402
from .history_dialog import HistoryDialog  # noqa: E402
from .cli import describe_download, human_size  # noqa: E402
from .permissions_page import PermissionsPage  # noqa: E402
from .security_page import SecurityPage  # noqa: E402
from .sizes_page import SizesPage  # noqa: E402
from .settings import SETTINGS  # noqa: E402
from .system import SystemUpdater  # noqa: E402
from .system_page import SystemPage  # noqa: E402
from .widgets import MEGABYTE, Progress, app_tile, clear, hero, label, page_box, scrolled, text_button  # noqa: E402
from .widgets import icon_button  # noqa: E402

APP_ID = "io.github.abdulrahman1s.Nixbox"

CSS = """
.hero-title { font-size: 1.7em; font-weight: 800; }
.app-tile { border-radius: 12px; background: alpha(currentColor, 0.08); min-width: 44px; min-height: 44px; }
.app-tile-large { border-radius: 18px; min-width: 76px; min-height: 76px; }
.app-name { font-weight: 600; }
.version-new { font-weight: 700; color: @accent_color; }
/* The desktop theme makes windows see-through; text over text is unreadable. */
floating-sheet > sheet, bottom-sheet > sheet { background-color: @popover_bg_color; }
progressbar > trough, progressbar > trough > progress { min-height: 6px; border-radius: 3px; }
.release-version { font-size: 1.35em; font-weight: 800; }
.release-code { font-family: monospace; padding: 10px; border-radius: 8px; background: alpha(currentColor, 0.07); }
.badge { padding: 2px 9px; border-radius: 9px; font-size: 0.85em; font-weight: 700; }
.badge-attacked { background: @error_bg_color; color: @error_fg_color; }
.badge-critical { background: alpha(@warning_color, 0.2); color: @warning_color; }
columnview.sizes, columnview.sizes > listview, columnview.sizes > header { background: none; }
columnview.sizes > listview > row > cell { padding: 6px 8px; }
.update-card { padding: 20px; }
.update-percent { font-size: 2.6em; font-weight: 800; }
.update-bar > trough, .update-bar > trough > progress { min-height: 12px; border-radius: 6px; }
.step { min-width: 24px; min-height: 24px; border-radius: 12px; font-size: 0.85em; font-weight: 700; background: alpha(currentColor, 0.1); }
.step-now { background: @accent_bg_color; color: @accent_fg_color; }
.step-done { background: #26a641; color: white; }
.board-tip { padding: 8px 12px; border-radius: 10px; background: @popover_bg_color; color: @popover_fg_color;
  box-shadow: 0 2px 10px alpha(black, 0.4); border: 1px solid alpha(currentColor, 0.15); }
.picture-remove { min-width: 22px; min-height: 22px; padding: 0; margin: 4px; }
.step-dot { min-width: 8px; min-height: 8px; border-radius: 4px; background: alpha(currentColor, 0.3); }
.numbers { font-feature-settings: "tnum"; }
"""

PHASES = {
    "checking": "Finding the newest release…",
    "preparing": "Checking your configuration…",
    "building": "Building…",
    "installing": "Installing… enter your password if asked",
}


class AppRow(Gtk.ListBoxRow):
    def __init__(self, window, status):
        super().__init__(activatable=True, selectable=False)
        self.window, self.status, self.app = window, status, status.app
        self.add_css_class("app-row")

        name = Gtk.Box(spacing=8)
        name.append(label(self.app.name, ["app-name"]))
        text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2, hexpand=True, valign=Gtk.Align.CENTER)
        text.append(name)
        text.append(self._versions())

        self.update_button = Gtk.Button(label="Update", valign=Gtk.Align.CENTER, visible=status.outdated)
        self.update_button.update_property([Gtk.AccessibleProperty.LABEL], [f"Update {self.app.name}"])
        self.update_button.connect("clicked", lambda _button: window.start([self.app]))
        self.notes = Gtk.Button(label="What's new", valign=Gtk.Align.CENTER, css_classes=["flat"], visible=status.outdated)
        self.notes.update_property([Gtk.AccessibleProperty.LABEL], [f"Release notes for {self.app.name}"])
        self.notes.connect("clicked", lambda _button: NotesDialog(window, status).present(window))

        main = Gtk.Box(spacing=12, hexpand=True)
        main.append(app_tile(self.app.icon, not self.app.gui))
        main.append(text)
        self.buttons = Gtk.Box(spacing=6, valign=Gtk.Align.CENTER)
        self.buttons.append(self.notes)
        self.buttons.append(self.update_button)
        self.buttons.append(Gtk.Image(icon_name="go-next-symbolic", css_classes=["dim-label"]))
        self.top = Gtk.Box(spacing=12)
        self.top.append(main)
        self.top.append(self.buttons)
        self.set_narrow(window.narrow)

        self.progress = Progress(lambda: window.toggle_pause(self.app), lambda: window.cancel_app(self.app), margin_top=10)

        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, margin_top=12, margin_bottom=12, margin_start=14, margin_end=14)
        box.append(self.top)
        box.append(self.progress)
        self.set_child(box)

    def set_narrow(self, narrow):
        """The buttons go below, so that the versions stay readable."""
        self.top.set_orientation(Gtk.Orientation.VERTICAL if narrow else Gtk.Orientation.HORIZONTAL)
        self.top.set_spacing(6 if narrow else 12)
        self.buttons.set_halign(Gtk.Align.END if narrow else Gtk.Align.FILL)

    def _versions(self):
        status = self.status
        line = Gtk.Box(spacing=6)
        if status.outdated:
            line.append(label(status.installed, ["dim-label", "numbers"]))
            line.append(label("→", ["dim-label"]))
            line.append(label(status.latest, ["version-new", "numbers"]))
            if status.size:
                line.append(label(f"· {human_size(status.size)}", ["dim-label", "numbers"]))
        elif status.error:
            line.append(label(f"{status.installed} · {status.error}", ["warning"], tooltip_text=status.error))
        else:
            line.append(label(f"{status.installed} · {self.app.summary}", ["dim-label"]))
        return line

    def show_progress(self, *args, **options):
        self.update_button.set_visible(False)
        self.progress.show(*args, **options)

    def hide_progress(self):
        self.progress.hide()
        self.update_button.set_visible(self.status.outdated)


class NotesDialog(Adw.Dialog):
    """Release notes of every version the update brings."""

    MAX_BLOCKS = 200  # per release

    def __init__(self, window, status):
        super().__init__(content_width=620, content_height=720, title=status.app.name)
        self.status, self.latest = status, status.latest or status.installed
        span = f"{status.installed} → {status.latest}" if status.outdated else status.installed
        header = Adw.HeaderBar(title_widget=Adw.WindowTitle(title=status.app.name, subtitle=span))
        browser = Gtk.Button(label="Open in Browser", css_classes=["flat"])
        browser.connect("clicked", lambda _button: Gtk.UriLauncher(
            uri=status.app.notes(self.latest)).launch(window, None, None))
        header.pack_start(browser)
        self.stack = Gtk.Stack(transition_type=Gtk.StackTransitionType.CROSSFADE)
        self.stack.add_named(Adw.Spinner(width_request=32, height_request=32, halign=Gtk.Align.CENTER, valign=Gtk.Align.CENTER), "loading")
        self.message = Adw.StatusPage()
        self.stack.add_named(self.message, "message")
        self.body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8, margin_top=12, margin_bottom=24, margin_start=20, margin_end=20)
        # The first link takes the focus; that must not scroll the page to it.
        self.port = Gtk.Viewport(child=self.body, scroll_to_focus=False)
        self.stack.add_named(Gtk.ScrolledWindow(child=self.port, hscrollbar_policy=Gtk.PolicyType.NEVER, vexpand=True), "notes")
        view = Adw.ToolbarView(content=self.stack)
        view.add_top_bar(header)
        if status.outdated:
            update = Gtk.Button(label=f"Update to {status.latest}", halign=Gtk.Align.CENTER, margin_top=10, margin_bottom=10,
                                css_classes=["pill", "suggested-action"], sensitive=not window.busy)
            update.connect("clicked", lambda _button: (self.close(), window.start([status.app])))
            view.add_bottom_bar(update)
        self.set_child(view)

        def work():
            try:
                result = notes.load(status.app, status.installed, self.latest, engine.state_path())
            except Exception as error:
                result = error
            GLib.idle_add(self._loaded, result)

        threading.Thread(target=work, daemon=True).start()

    def _loaded(self, result):
        if isinstance(result, Exception) or not result[0]:
            failed = isinstance(result, Exception)
            self.message.set_title("Could not load the release notes" if failed else "No release notes")
            self.message.set_description(GLib.markup_escape_text(
                str(result) if failed else f"{self.status.app.name} publishes none for this version."))
            self.stack.set_visible_child_name("message")
            return
        found, older = result
        for entry in found:
            title = Gtk.Box(spacing=10, margin_top=14)
            title.append(label(entry.version, ["release-version", "numbers"]))
            title.append(label(entry.date, ["dim-label", "numbers"], valign=Gtk.Align.BASELINE))
            self.body.append(title)
            content = notes.blocks(entry.text)
            for kind, level, markup in content[:self.MAX_BLOCKS]:
                self.body.append(self._block(kind, level, markup))
            if len(content) > self.MAX_BLOCKS:
                self.body.append(label("The rest is on the web page.", ["dim-label"]))
        if older:
            self.body.append(label(f"{older} older releases are not shown.", ["dim-label"], margin_top=14))
        self.stack.set_visible_child_name("notes")
        GLib.timeout_add(500, lambda: self.port.set_scroll_to_focus(True))

    @staticmethod
    def _block(kind, level, markup):
        text = Gtk.Label(xalign=0, wrap=True, wrap_mode=Pango.WrapMode.WORD_CHAR, hexpand=True)
        try:
            Pango.parse_markup(re.sub(r"</?a\b[^>]*>", "", markup), -1, "\0")
            text.set_markup(markup)
        except GLib.Error:
            text.set_text(re.sub(r"<[^>]+>", "", markup))
        if kind == "heading":
            text.add_css_class("heading")
            text.set_margin_top(8)
        elif kind == "code":
            text.add_css_class("release-code")
        elif kind == "item":
            row = Gtk.Box(spacing=8, margin_start=4 + 16 * level)
            row.append(Gtk.Label(label="•", valign=Gtk.Align.START, css_classes=["dim-label"]))
            row.append(text)
            return row
        return text


def installed():
    """The program that opening the app would start."""
    folders = (f"/etc/profiles/per-user/{GLib.get_user_name()}/bin", "/run/current-system/sw/bin")
    return next((path.resolve() for path in (Path(folder, "nixbox") for folder in folders) if path.exists()), None)


class Window(Adw.ApplicationWindow):
    def __init__(self, application):
        super().__init__(application=application, title="Nixbox", default_width=940, default_height=760)
        self.set_size_request(380, 420)
        self.repo = engine.repo_path()
        self.control = engine.download.Control(*engine.load_limits())
        self.rows, self.statuses, self.narrow = {}, [], False
        self.updater, self.phase = None, None
        self.cores_timer = 0
        # Apps of the running update with what each is doing, and the ones that
        # were chosen too late to join it.
        self.active, self.queue, self.batch = {}, [], False
        self.checking = self.cleaning = False
        self.answer = self.question = None
        self.cpu_text = ""
        # Closed while something runs: the window hides, the work goes on.
        # The hook is there because a dialog at work keeps "close-request" to itself.
        self.away = self.unseen = self.told = False
        GObject.add_emission_hook(self, "close-request", self._before_close)
        self.connect("close-request", lambda _window: self.busy)

        self.toasts = Adw.ToastOverlay()
        self.stack = Gtk.Stack(transition_type=Gtk.StackTransitionType.CROSSFADE)
        self.system, self.security = SystemPage(self), SecurityPage(self)
        self.sizes, self.generations, self.clean = SizesPage(self), GenerationsPage(self), CleanPage(self)
        # A tall page must not force its height on the others in a small tile.
        self.views = Adw.ViewStack(vhomogeneous=False, hhomogeneous=False)
        self.discover, self.permissions = DiscoverPage(self), PermissionsPage(self)
        # What keeps the computer in order is behind one tab.
        self.upkeep = Adw.ViewStack(vhomogeneous=False, hhomogeneous=False, vexpand=True)
        for page, name, title, icon in ((self.system, "system", "System", "computer-symbolic"),
                                        (self.security, "security", "Security", "security-high-symbolic"),
                                        (self.sizes, "sizes", "Sizes", "drive-harddisk-symbolic"),
                                        (self.generations, "generations", "Generations", "view-list-symbolic"),
                                        (self.clean, "clean", "Clean Up", "user-trash-symbolic")):
            if page is not self.system or SETTINGS.system:
                self.upkeep.add_titled_with_icon(page, name, title, icon)
        self.kinds = Adw.InlineViewSwitcher(stack=self.upkeep, display_mode=Adw.InlineViewSwitcherDisplayMode.LABELS, halign=Gtk.Align.CENTER)
        self.maintenance = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        self.maintenance.append(Gtk.ScrolledWindow(child=self.kinds, vscrollbar_policy=Gtk.PolicyType.NEVER, margin_top=12, margin_bottom=4, margin_start=12, margin_end=12))
        self.maintenance.append(self.upkeep)
        for page, name, title, icon in ((self.discover, "discover", "Discover", "system-search-symbolic"),
                                        (self.stack, "apps", "Apps", "view-grid-symbolic"),
                                        (self.permissions, "permissions", "Permissions", "security-medium-symbolic"),
                                        (self.maintenance, "maintenance", "Maintenance", "applications-system-symbolic")):
            self.views.add_titled_with_icon(page, name, title, icon)
        self.views.set_visible_child(self.stack)
        self.views.connect("notify::visible-child", self._on_view)
        self.upkeep.connect("notify::visible-child", self._on_view)
        self.toasts.set_child(self.views)

        switcher = Adw.ViewSwitcher(stack=self.views, policy=Adw.ViewSwitcherPolicy.WIDE)
        header = Adw.HeaderBar(title_widget=switcher)
        self.refresh_button = icon_button("view-refresh-symbolic", "Check again", lambda _button: self.refresh(), ["flat"])
        header.pack_start(self.refresh_button)
        self.add_button = icon_button("list-add-symbolic", "Add an app", lambda _button: self.show_page("discover"), ["flat"])
        header.pack_start(self.add_button)
        header.pack_end(self._limits_button())
        header.pack_end(icon_button("document-open-recent-symbolic", "History and undo", lambda _button: HistoryDialog(self).present(self), ["flat"]))
        view = Adw.ToolbarView(content=self.toasts)
        view.add_top_bar(header)
        # An update keeps this program running, also after a rebuild replaced it.
        self.newer = Adw.Banner(button_label="Restart")
        self.newer.connect("button-clicked", lambda _banner: self.restart())
        self.connect("notify::is-active", lambda *_: self._look_for_newer())
        view.add_top_bar(self.newer)
        # On a narrow tile the page tabs move to the bottom.
        tabs = Adw.ViewSwitcherBar(stack=self.views)
        view.add_bottom_bar(tabs)
        name = Adw.WindowTitle(title="Nixbox")
        for width in (860, 640):
            narrow = Adw.Breakpoint.new(Adw.BreakpointCondition.parse(f"max-width: {width}sp"))
            narrow.add_setter(tabs, "reveal", True)
            # No room for a title next to the buttons on the narrowest.
            narrow.add_setter(header, "title-widget", name if width != 640 else Gtk.Box())
            if width == 640:
                narrow.add_setter(self.sizes.split, "orientation", Gtk.Orientation.VERTICAL)
                narrow.connect("apply", lambda _point: self._set_narrow(True))
                narrow.connect("unapply", lambda _point: self._set_narrow(False))
            self.add_breakpoint(narrow)
        view.add_bottom_bar(self._usage_bar())
        self.set_content(view)

        loading = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=16, valign=Gtk.Align.CENTER)
        loading.append(Adw.Spinner(width_request=36, height_request=36, halign=Gtk.Align.CENTER))
        loading.append(Gtk.Label(label="Checking for updates…", css_classes=["dim-label"]))
        self.stack.add_named(loading, "loading")

        self.failure = Adw.StatusPage(icon_name="network-offline-symbolic", title="Could not check for updates")
        retry = Gtk.Button(label="Try Again", halign=Gtk.Align.CENTER, css_classes=["pill", "suggested-action"])
        retry.connect("clicked", lambda _button: self.check())
        self.failure.set_child(retry)
        self.stack.add_named(self.failure, "failure")

        self.page = page_box()
        self.stack.add_named(scrolled(self.page), "list")

        refresh = Gio.SimpleAction(name="refresh")
        refresh.connect("activate", lambda *_: self.refresh())
        self.add_action(refresh)
        self._recall()
        self.check()
        self.system.refresh()
        # The other pages get ready while this one is read.
        GLib.timeout_add(1200, self._prepare_pages)

    def _prepare_pages(self):
        for page in (self.sizes, self.generations, self.clean):
            if not page.loaded and not self.busy:
                page.refresh()
        if not self.security.loaded:
            self.security.open()  # asks the flaw database once a day
        return GLib.SOURCE_REMOVE

    def page_now(self):
        page = self.views.get_visible_child()
        return self.upkeep.get_visible_child() if page is self.maintenance else page

    def show_page(self, name):
        if name in ("apps", "discover", "permissions"):
            self.views.set_visible_child_name(name)
        else:
            self.upkeep.set_visible_child_name(name)
            self.views.set_visible_child(self.maintenance)

    def _on_view(self, *_):
        page = self.page_now()
        if page is self.discover or page is self.security and not page.loaded:
            page.open()
        elif page is self.permissions:
            page.refresh()
        elif page in (self.sizes, self.generations, self.clean):
            page.refresh()  # keeps showing what it has meanwhile

    def _set_narrow(self, narrow):
        self.narrow = narrow
        for row in self.rows.values():
            row.set_narrow(narrow)

    def security_news(self):
        """The tab gets a dot when something there should not wait."""
        page = self.security
        attacked = any(found.attacked and found.fixed for found in page.report.findings) if page.report else False
        urgent = bool(attacked or page.advice())
        self.upkeep.get_page(page).set_needs_attention(urgent)
        self.views.get_page(self.maintenance).set_needs_attention(urgent)
        if page.loaded:
            page.show_report()

    def refresh(self):
        page = self.page_now()
        if self.busy:
            return
        if page is self.stack:
            self.check()
        else:
            page.refresh()

    # ── One task at a time ───────────────────────────────────

    @property
    def busy(self):
        return bool(self.updater or self.cleaning)

    def sync_busy(self):
        busy = self.busy
        self.refresh_button.set_sensitive(not busy and not self.checking)
        blocked = busy and not self.batch  # more apps can join an app update
        if self.rows:
            self.all_button.set_sensitive(not blocked)
        for row in self.rows.values():
            row.update_button.set_sensitive(not blocked)
        self.system.set_busy(busy)
        self.clean.set_busy(busy)
        self.generations.set_busy(busy)
        self.security.set_busy(busy)
        self.sizes.set_busy(busy)
        self.add_button.set_sensitive(not busy)

    def new_control(self):
        self.control = engine.download.Control(self.control.limit, self.control.cores)
        return self.control

    def begin(self, updater, task, on_finish):
        """Run an update on its own thread; False when something else runs."""
        if self.busy:
            return False
        self.updater = updater
        self.pulse = GLib.timeout_add(120, self._pulse)
        self.monitor = usage.Monitor()
        self.watch = GLib.timeout_add_seconds(1, self._show_usage)
        self.sync_busy()

        def finish(result):
            GLib.source_remove(self.pulse)
            GLib.source_remove(self.watch)
            self.usage.set_reveal_child(False)
            self.updater = None
            self.sync_busy()
            self.told = False
            on_finish(result)
            if self.away and not isinstance(result, engine.Cancelled):
                failed = isinstance(result, Exception)
                if not self.told:
                    self.announce("It did not work" if failed else "Finished", str(result) if failed else "Open Nixbox to see the result.")
                    self.unseen = True
                self.unseen |= failed
            self.leave()

        def work():
            try:
                result = task()
            except Exception as error:
                result = error
            GLib.idle_add(finish, result)

        # Not a daemon: closing the window lets it clean up after itself.
        threading.Thread(target=work).start()
        return True

    # ── Limits and usage ─────────────────────────────────────

    def _limits_button(self):
        limit, cores, available = self.control.limit, self.control.cores, os.cpu_count() or 1
        grid = Gtk.Grid(row_spacing=10, column_spacing=18, margin_top=8, margin_bottom=8, margin_start=8, margin_end=8)

        def limiter(row, title, unit, value, active):
            switch = Gtk.Switch(active=active, valign=Gtk.Align.CENTER, halign=Gtk.Align.END)
            name = label(title, ["app-name"], hexpand=True, mnemonic_widget=switch)
            value.set_sensitive(active)
            value.update_property([Gtk.AccessibleProperty.LABEL], [f"{title}, {unit}"])
            grid.attach(name, 0, row, 1, 1)
            grid.attach(switch, 1, row, 1, 1)
            grid.attach(label(unit, ["dim-label"]), 0, row + 1, 1, 1)
            grid.attach(value, 1, row + 1, 1, 1)
            switch.connect("notify::active", self._on_limits)
            value.connect("value-changed", self._on_limits)
            return switch

        self.speed = Gtk.SpinButton.new_with_range(0.1, 100, 0.5)
        self.speed.set_digits(1)
        self.speed.set_value(limit / MEGABYTE if limit else 2)
        self.cores = Gtk.SpinButton.new_with_range(1, available, 1)
        self.cores.set_value(cores or max(1, available // 2))
        self.limit_switch = limiter(0, "Limit download speed", "megabytes per second", self.speed, bool(limit))
        self.cores_switch = limiter(2, "Limit processor use", f"of {available} cores", self.cores, bool(cores))
        self.limits_button = Gtk.MenuButton(tooltip_text="Download and processor limits", popover=Gtk.Popover(child=grid))
        self._show_limits()
        return self.limits_button

    def _show_limits(self):
        parts = []
        if self.control.limit:
            parts.append(f"{self.control.limit / MEGABYTE:.1f} MB/s")
        if self.control.cores:
            parts.append(f"{self.control.cores} core{'s' if self.control.cores > 1 else ''}")
        self.limits_button.set_label("Max " + ", ".join(parts) if parts else "No limits")

    def _on_limits(self, *_):
        speed, cores = self.limit_switch.get_active(), self.cores_switch.get_active()
        self.speed.set_sensitive(speed)
        self.cores.set_sensitive(cores)
        # A running download follows its limit right away.
        self.control.limit = int(self.speed.get_value() * MEGABYTE) if speed else 0
        self.control.cores = self.cores.get_value_as_int() if cores else 0
        self._show_limits()
        try:
            engine.save_limits(self.control.limit, self.control.cores)
        except OSError as error:
            self.toast(f"The limits could not be saved: {error.strerror}")
        # Not at every click of the + button: a running build starts again.
        if self.cores_timer:
            GLib.source_remove(self.cores_timer)
        self.cores_timer = GLib.timeout_add(1500, self._apply_cores)

    def _apply_cores(self, now=False):
        self.cores_timer = 0
        result = self.updater.apply_cores(now) if self.updater else None
        cores = self.control.cores
        text = f"{cores} core{'s' if cores > 1 else ''}" if cores else "all cores"
        if result is True:
            self.toast(f"The build goes on with {text}")
        elif result:
            name, seconds = result
            toast = Adw.Toast(title=GLib.markup_escape_text(f"{name} has been building for {seconds / 60:.0f} min. The new limit starts after it."),
                              button_label="Start It Again Now", timeout=10)
            toast.connect("button-clicked", lambda _toast: self._apply_cores(now=True))
            self.toasts.add_toast(toast)
        return False

    def _usage_bar(self):
        """What an update uses, shown while one runs."""
        grid = Gtk.Grid(column_spacing=12, row_spacing=6, column_homogeneous=False,
                        margin_top=10, margin_bottom=10, margin_start=18, margin_end=18)
        self.meters = {}
        for row, name in enumerate(("Processor", "Memory")):
            bar = Gtk.LevelBar(min_value=0, max_value=1, hexpand=True, valign=Gtk.Align.CENTER)
            bar.update_property([Gtk.AccessibleProperty.LABEL], [f"{name} use of the computer"])
            text = label("", ["caption", "numbers"])
            grid.attach(label(name, ["caption", "dim-label"]), 0, row, 1, 1)
            grid.attach(bar, 1, row, 1, 1)
            grid.attach(text, 2, row, 1, 1)
            self.meters[name] = bar, text
        self.usage = Gtk.Revealer(child=grid, transition_type=Gtk.RevealerTransitionType.SLIDE_UP)
        return self.usage

    def _show_usage(self):
        now = self.monitor.read()
        self.cpu_text = f"{now.build_cores:.1f} cores"
        total = now.memory_total or 1
        for name, value, text in (
                ("Processor", now.cpu, f"{now.cpu:.0%} · update {now.build_cores:.1f} of {os.cpu_count()} cores"),
                ("Memory", now.memory / total, f"{human_size(now.memory)} of {human_size(total)} · update {human_size(now.build_memory) or '0 MB'}")):
            bar, caption = self.meters[name]
            bar.set_value(value)
            caption.set_label(text)
        self.usage.set_reveal_child(True)
        return GLib.SOURCE_CONTINUE

    # ── Checking ─────────────────────────────────────────────

    def _recall(self):
        """Show the last answer, with the versions installed now."""
        found, self.checked = engine.remembered(self.repo)
        if found:
            self.statuses = found
            self._show_list()

    def check(self):
        if self.checking or self.busy:
            return
        self.checking = True
        self.refresh_button.set_sensitive(False)
        if self.statuses:
            self._show_head()
        else:
            self.stack.set_visible_child_name("loading")

        def work():
            try:
                result = engine.check(self.repo)
                engine.remember(result)
            except Exception as error:  # shown to the user instead of a dead window
                result = error
            GLib.idle_add(self._checked, result)

        threading.Thread(target=work, daemon=True).start()

    def _checked(self, result):
        self.checking = False
        self.sync_busy()
        if isinstance(result, Exception) or (result and all(status.error for status in result)):
            message = str(result) if isinstance(result, Exception) else result[0].error
            if self.statuses:  # the last answer is still worth showing
                for app in self.queue:
                    if app in self.rows:
                        self.rows[app].hide_progress()
                self.queue = []
                self._show_head()
                self.toast(f"Could not check for updates: {message}")
                return
            self.failure.set_description(GLib.markup_escape_text(message))
            self.stack.set_visible_child_name("failure")
            self.queue = []
            return
        self.checked = datetime.now().timestamp()
        if result != self.statuses:
            self.statuses = result
            self._show_list()
            self.security_news()
        else:  # keep the rows, and with them the focus and the place
            self._show_head()
        self._start_queue()
        self.leave()

    def _show_list(self):
        clear(self.page)
        self.rows = {}
        outdated = [status for status in self.statuses if status.outdated]
        current = [status for status in self.statuses if not status.outdated]
        self.head = Adw.Bin()
        self.page.append(self.head)
        self._show_head()
        # Updates are what the page is for; they stay together at the top.
        groups = engine.by_category(current)
        for title, group in ([("Available", outdated)] if outdated else []) + groups:
            section = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
            section.append(label(title, ["heading"], margin_start=4))
            listing = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
            for status in group:
                row = AppRow(self, status)
                self.rows[status.app] = row
                listing.append(row)
            listing.connect("row-activated", lambda _list, row: AppDialog(self, row.status).present(self))
            section.append(listing)
            self.page.append(section)
        self.views.get_page(self.stack).set_badge_number(len(outdated))
        self.stack.set_visible_child_name("list")
        self.sync_busy()

    def _show_head(self):
        self.head.set_child(self._hero([status for status in self.statuses if status.outdated]))
        self.sync_busy()

    def _hero(self, outdated):
        if outdated:
            title = f"{len(outdated)} update{'s' if len(outdated) > 1 else ''} available"
        else:
            title = "Everything is up to date"
        size = sum(status.size or 0 for status in outdated)
        when = datetime.fromtimestamp(self.checked)
        checked = "Checking…" if self.checking else f"Checked at {when:%H:%M}" if when.date() == datetime.now().date() else f"Checked on {when:%d %B, %H:%M}"
        self.all_button = text_button("Update All", lambda: self.start([status.app for status in outdated]),
                                      ["pill", "suggested-action"], visible=len(outdated) > 1)
        return hero(title, f"{human_size(size)} to download · {checked}" if size else checked, self.all_button)

    def changed_apps(self):
        """An app was added or removed."""
        if self.page_now() in (self.sizes, self.permissions):
            self.page_now().refresh()
        elif self.discover.packages:
            self.discover.show()  # says which ones are installed
        self.check()

    # ── Updating ─────────────────────────────────────────────

    def start(self, apps):
        """Update apps, along with those already on their way."""
        if self.busy and not self.batch:
            return
        apps = [app for app in apps if app not in self.active and app not in self.queue]
        if self.checking:  # starts as soon as the check is over
            self.queue += apps
            for app in apps:
                self.rows[app].show_progress("Starting…", 0.0)
            return
        if self.batch:
            for app in apps:
                if self.updater and self.updater.add(app):
                    self.active[app] = "waiting"
                else:
                    self.queue.append(app)
            self._pulse()
            return
        updater = engine.Updater(
            self.repo, lambda phase, **details: GLib.idle_add(self._on_progress, phase, details),
            self._ask_install, privileged=(engine.PKEXEC,), control=self.new_control())
        self.active, self.phase, self.batch = dict.fromkeys(apps, "waiting"), None, True
        if not self.begin(updater, lambda: updater.update(apps), self._finished):
            self.active, self.batch = {}, False
            return
        self._pulse()

    def _pulse(self):
        for app, state in self.active.items():
            row = self.rows.get(app)
            if not row or state == "downloading":
                continue
            if state == "cancelling":
                row.show_progress("Cancelling…", stoppable=False)
            elif self.phase:
                row.show_progress(PHASES[self.phase], stoppable=self.phase != "installing")
            elif state == "checking":
                row.show_progress(PHASES["checking"])
            else:
                row.show_progress(*{"waiting": ("Waiting…", 0.0), "downloaded": ("Downloaded, waiting for the others", 1.0)}[state])
        for app in self.queue:
            if app in self.rows:
                self.rows[app].show_progress("Next, after this installation", 0.0)
        self.system.pulse()
        return GLib.SOURCE_CONTINUE

    def _on_progress(self, phase, details):
        app = details.get("app")
        if phase == "log" or not self.batch:
            return
        if not app:
            self.phase = phase
        elif app not in self.active:
            return
        elif phase in ("failed", "cancelled"):
            del self.active[app]
            if app in self.rows:
                self.rows[app].hide_progress()
            if phase == "failed" and self.active:  # alone, it is the result
                self.toast(details["error"])
        elif self.active[app] != "cancelling":
            self.active[app] = phase
            if phase == "downloading" and app in self.rows:
                total = details["total"]
                self.rows[app].show_progress(describe_download(details), details["done"] / total if total else None,
                                             downloading=details["state"] != "waiting", paused=details["state"] == "paused")

    def toggle_pause(self, app=None):
        job = self.updater.jobs.get(app) if app and self.updater else None
        control = job.control if job else self.control
        if control.paused:
            control.resume()
        elif not job and isinstance(self.updater, SystemUpdater):
            self.updater.pause()
        else:
            control.pause()

    def cancel(self):
        if self.updater and self.updater.cancel():
            self.queue = []
            self.active = dict.fromkeys(self.active, "cancelling")
            self._pulse()
            self.system.cancelling()
            self._drop_question()

    def cancel_app(self, app):
        if app in self.queue:
            self.queue.remove(app)
            self.rows[app].hide_progress()
        elif app in self.active and self.updater:
            if self.updater.cancel_app(app):
                self.active[app] = "cancelling"
                self._pulse()
            else:
                self.toast("Too late to cancel, it is being installed.")

    def _drop_question(self):
        """Answer an open question with no, so that a cancelled update ends."""
        if self.answer:
            self.answer.set()
        if self.question:
            self.question.force_close()
            self.question = None

    def ask(self, heading, body, action, details=None):
        """Ask from a worker thread and wait for the answer."""
        self.answer, answers = threading.Event(), []

        def answered(yes):
            answers.append(yes)
            self.answer.set()

        def show():
            if not self.answer.is_set():
                self.question = self.dialog(heading, body, action, on_answer=answered, details=details)
                if self.away:
                    self.announce(heading, "Open Nixbox to answer.", urgent=True)
            return GLib.SOURCE_REMOVE

        GLib.idle_add(show)
        self.answer.wait()
        return bool(answers and answers[0])

    def dialog(self, heading, body, action, on_answer, destructive=False, details=None):
        dialog = Adw.AlertDialog(heading=heading, body=body)
        if details and details[1]:
            dialog.set_extra_child(self._details(*details))
        dialog.add_response("cancel", "Cancel")
        dialog.add_response("yes", action)
        dialog.set_response_appearance("yes", Adw.ResponseAppearance.DESTRUCTIVE if destructive else Adw.ResponseAppearance.SUGGESTED)
        dialog.set_default_response("cancel" if destructive else "yes")
        dialog.set_close_response("cancel")
        dialog.connect("response", lambda _dialog, response: on_answer(response == "yes"))
        dialog.present(self)
        return dialog

    def _ask_install(self, plan):
        # The click and the password are enough when nothing else changes.
        # A password prompt out of nowhere is not, so a hidden window asks.
        if not (self.away or plan.other_changes or plan.pending_edits or plan.failed or plan.next_boot):
            return True
        parts = []
        if plan.failed:
            names = ", ".join(app.name for app in plan.failed)
            parts.append(f"{names} did not build with the new version and stays as it is.")
        if plan.pending_edits:
            parts.append("Your configuration has edits that are not active yet. They are installed too.")
        if plan.next_boot:
            parts.append("This takes effect after a restart.")
        names = ", ".join(app.name for app, _old, _new in plan.updates)
        return self.ask(f"Install {names}?", "\n\n".join(parts) or "It is downloaded and built.", "Install", details=("Other changes", "\n".join(plan.other_changes)))

    def _finished(self, result):
        apps, self.phase, self.active, self.batch = list(self.active), None, {}, False
        for app in apps:
            if app in self.rows:
                self.rows[app].hide_progress()
        self.sync_busy()
        if isinstance(result, engine.Cancelled):
            self.toast("Cancelled. Partial downloads continue next time.")
        elif isinstance(result, Exception):
            self.show_error(result)
        else:
            names = ", ".join(app.name for app, _old, _new in result.updates)
            again = "Restart" if result.next_boot else "Reopen it" if len(result.updates) == 1 else "Reopen them"
            self.toast(f"{names} updated. {again} to use the new version.")
        if isinstance(result, engine.Cancelled):
            self._start_queue()
        else:
            self._recall()  # the new versions, without waiting for the check
            self.check()  # then goes on with the queue

    def _start_queue(self):
        apps, self.queue = [app for app in self.queue if app in self.rows and self.rows[app].status.outdated], []
        if apps:
            self.start(apps)

    def show_error(self, error, heading="Update failed"):
        if isinstance(error, engine.Unclean):
            heading = "Restart needed"
        if self.away:
            self.announce(heading, str(error) or type(error).__name__)
            self.unseen = True
        known = isinstance(error, engine.UpdateError)
        dialog = Adw.AlertDialog(heading=heading, body=str(error) or type(error).__name__)
        if known and error.details:
            dialog.set_extra_child(self._details("Details", error.details))
        dialog.add_response("close", "Close")
        dialog.present(self)

    @staticmethod
    def _details(title, content):
        text = Gtk.TextView(editable=False, monospace=True, wrap_mode=Gtk.WrapMode.WORD_CHAR,
                            top_margin=10, bottom_margin=10, left_margin=10, right_margin=10)
        text.get_buffer().set_text(content)
        if language := highlight.guess(content):
            highlight.Painter(text.get_buffer(), Adw.StyleManager.get_default().get_dark()).paint(0, content, language)
        return Gtk.Expander(label=title, child=Gtk.ScrolledWindow(
            child=text, min_content_height=220, css_classes=["card"], margin_top=8))

    def toast(self, text):
        if self.away:
            self.announce("Nixbox", text)
        self.toasts.add_toast(Adw.Toast(title=GLib.markup_escape_text(text), timeout=5))

    # ── Going on without a window ────────────────────────────

    def _before_close(self, window, *_):
        if window is self and self.busy and not self.away:
            self.away = True
            self.set_visible(False)
            self.announce("Going on in the background", "Open Nixbox to see the progress or to cancel.")
        return True  # keep the hook

    def end(self):
        """The session ends: stop what can be stopped, and quit."""
        if self.cleaning or (self.updater and not self.updater.cancel()):
            return
        self.queue = []
        self._drop_question()
        self.destroy()

    def _look_for_newer(self):
        self.newer.set_title("A newer Nixbox is installed" +
                             (". Restarting stops the update, but keeps what was downloaded." if self.updater else ""))
        self.newer.set_revealed(installed() not in (None, self.get_application().program))

    def restart(self):
        if self.cleaning or (self.updater and self.updater.installing):
            self.toast("This has to finish first")
            return
        self.newer.set_revealed(False)
        self._drop_question()
        if self.updater:
            self.cancel()

        def go():
            if self.busy:
                return GLib.SOURCE_CONTINUE  # until the update has stopped
            self.get_application().next = installed()
            self.destroy()
            return GLib.SOURCE_REMOVE

        GLib.timeout_add(100, go)

    def come_back(self):
        """The app was opened, again or for the first time."""
        self.away = self.unseen = False
        self.get_application().withdraw_notification("state")
        self._look_for_newer()
        self.present()

    def announce(self, title, text, urgent=False):
        """One notification at a time; clicking it opens the window."""
        self.told = True
        note = Gio.Notification.new(title)
        note.set_body(text)
        note.set_icon(Gio.ThemedIcon.new("system-software-install"))
        note.set_priority(Gio.NotificationPriority.HIGH if urgent else Gio.NotificationPriority.NORMAL)
        note.set_default_action("app.show")
        self.get_application().send_notification("state", note)

    def leave(self):
        """Quit once a hidden window has nothing left to do or to show."""
        def quit():
            if self.away and not (self.busy or self.unseen or self.queue or self.checking):
                self.destroy()
            return GLib.SOURCE_REMOVE

        if self.away:
            GLib.timeout_add_seconds(2, quit)  # after the last notification is out


class Application(Adw.Application):
    def __init__(self):
        super().__init__(application_id=APP_ID)
        self.program, self.next = installed(), None  # what is installed now; what to start at the end

    def do_startup(self):
        Adw.Application.do_startup(self)
        provider = Gtk.CssProvider()
        # Above the user's stylesheet, which carries the whole desktop theme.
        provider.load_from_string(CSS)
        Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(), provider, Gtk.STYLE_PROVIDER_PRIORITY_USER + 1)
        close = Gio.SimpleAction(name="quit")
        close.connect("activate", lambda *_: self.props.active_window and self.props.active_window.close())
        self.add_action(close)
        show = Gio.SimpleAction(name="show")
        show.connect("activate", lambda *_: self.activate())
        self.add_action(show)
        self.set_accels_for_action("app.quit", ["<Control>q", "<Control>w"])
        self.set_accels_for_action("win.refresh", ["<Control>r", "F5"])
        for number in (signal.SIGINT, signal.SIGTERM):
            GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, number, self._on_signal)

    def _on_signal(self):
        for window in self.get_windows():
            if isinstance(window, Window):
                window.end()
        return GLib.SOURCE_CONTINUE

    def do_activate(self):
        # A hidden window is not the active one, but still there.
        window = next((window for window in self.get_windows() if isinstance(window, Window)), None) or Window(self)
        window.come_back()


def run():
    application = Application()
    application.run([])
    if application.next:
        os.execv(application.next, [str(application.next)])
