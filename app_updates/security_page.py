"""The Security page: known flaws in what is installed, and what fixes them."""

import threading
from datetime import date, datetime

from gi.repository import Adw, GLib, Gtk

from . import engine, security
from .widgets import clear, hero, label, page_box, paragraph, scrolled, text_button

BROWSERS = {"brave-origin"}
OLD = 30  # days
SHOWN = 8  # flaws per package


class SecurityPage(Gtk.Box):
    def __init__(self, window):
        super().__init__()
        self.window, self.report, self.error = window, security.last_report(engine.state_path()), None
        self.checking = self.loaded = False
        self.buttons = []
        self.box = page_box()
        view = scrolled(self.box)
        view.set_hexpand(True)
        self.append(view)

    def open(self):
        """Shown: check when the last answer is older than a day."""
        self.loaded = True
        if self.report and datetime.now().timestamp() - self.report.checked < 86400:
            self.show_report()
        else:
            self.refresh()

    def refresh(self):
        if self.checking:
            return
        self.checking, self.loaded, self.error = True, True, None
        self.show_report()

        def work():
            try:
                result = security.check(engine.state_path())
            except Exception as error:
                result = error
            GLib.idle_add(self._checked, result)

        threading.Thread(target=work, daemon=True).start()

    def _checked(self, result):
        self.checking = False
        if isinstance(result, Exception):
            self.error = result
        else:
            self.report = result
        self.show_report()

    def set_busy(self, busy):
        for button in self.buttons:
            button.set_sensitive(not busy)

    def advice(self):
        """[(title, text, button, handler)] that needs no flaw database."""
        found = []
        for status in self.window.statuses:
            if status.app.id in BROWSERS and status.outdated:
                found.append((f"Update {status.app.name}", f"{status.installed} → {status.latest}. "
                              "Browser releases nearly always fix security problems.",
                              "Update", lambda app=status.app: self._update(app)))
        system = self.window.system.status
        if system and system.installed_date:
            age = (date.today() - date.fromisoformat(system.installed_date)).days
            if age > OLD:
                found.append((f"System packages are {age} days old", "Fixes from the time since then are missing." if system.rev
                              else "No update is prepared yet; it comes in the background.",
                              "Show Update" if system.rev else None, self._system))
        return found

    def _update(self, app):
        self.window.views.set_visible_child_name("apps")
        self.window.start([app])

    def _system(self):
        self.window.views.set_visible_child_name("system")

    def show_report(self):
        clear(self.box)
        self.buttons = []
        advice, findings = self.advice(), self.report.findings if self.report else []
        attacked = sum(found.attacked for found in findings)
        if self.checking and not self.report:
            self.box.append(hero("Checking for known flaws…", "This downloads about 3 MB"))
        elif self.error and not self.report:
            self.box.append(hero("Could not check for known flaws", str(self.error), text_button("Try Again", self.refresh, ["pill"])))
        else:
            count = len(findings)
            title = (f"{attacked} package{'s' if attacked != 1 else ''} to update soon" if attacked
                     else f"{count} package{'s' if count != 1 else ''} with a critical flaw" if count else "No urgent flaws found")
            when = f"Checked {datetime.fromtimestamp(self.report.checked):%d %B, %H:%M}"
            if self.checking:
                when = "Checking again…"
            elif self.error:
                when = f"The new check failed: {self.error} · {when}"
            self.box.append(hero(title, when))
        if advice:
            self.box.append(self._section("Do this first", [self._advice(*entry) for entry in advice]))
        fixable = [found for found in findings if found.fixed]
        waiting = [found for found in findings if not found.fixed]
        if fixable:
            self.box.append(self._section("Fixed by the system update", [self._finding(found) for found in fixable],
                                          text_button("Show Update", self._system, ["flat"])))
        if waiting:
            self.box.append(self._section("No fix ready yet", [self._finding(found) for found in waiting]))
        if self.report:
            self.box.append(paragraph(
                "Lists flaws known to be used in attacks, and critical ones from the past year, from the US vulnerability database. "
                "Packages are matched by name and version, so one that Nix already patched can still show up here, and a flaw can be missed.",
                margin_start=4, margin_end=4))
        self.window.sync_busy()

    @staticmethod
    def _section(title, rows, button=None):
        head = Gtk.Box(margin_start=4)
        head.append(label(title, ["heading"], hexpand=True))
        if button:
            head.append(button)
        listing = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
        for row in rows:
            listing.append(row)
        section = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        section.append(head)
        section.append(listing)
        return section

    def _advice(self, title, text, action, handler):
        row = Adw.ActionRow(title=title, subtitle=text, use_markup=False)
        if action:
            button = text_button(action, handler, ["suggested-action"])
            self.buttons.append(button)
            row.add_suffix(button)
        return row

    def _finding(self, found):
        users = ", ".join(found.used_by[:4]) + (f" and {len(found.used_by) - 4} more" if len(found.used_by) > 4 else "")
        version = f"{found.version} → {found.fixed}" if found.fixed else found.version
        row = Adw.ExpanderRow(title=f"{found.package} {version}", use_markup=False,
                              subtitle=f"Used by {users}" if users else "Used by NixOS itself")
        worst = found.flaws[0]
        badge = label("Used in attacks", ["badge", "badge-attacked"]) if found.attacked else label(f"Critical {worst.score:g}", ["badge", "badge-critical"])
        badge.set_valign(Gtk.Align.CENTER)
        row.add_suffix(badge)
        for flaw in found.flaws[:SHOWN]:
            line = Adw.ActionRow(title=f"{flaw.id} · {flaw.score:g}", subtitle=flaw.summary, subtitle_lines=4, use_markup=False)
            line.add_suffix(text_button("Details", lambda link=flaw.link: Gtk.UriLauncher(uri=link).launch(self.window, None, None), ["flat"]))
            row.add_row(line)
        if len(found.flaws) > SHOWN:
            row.add_row(Adw.ActionRow(title=f"{len(found.flaws) - SHOWN} more"))
        return row
