"""The page of one app: its version, what it may use, and what to do with it."""

import shutil

from gi.repository import Adw, Gio, GLib, GObject, Gtk

from . import ai, engine, permissions
from .change_dialog import ChangeDialog, RemoveDialog
from .fix import Fixer
from .fix_dialog import FixDialog
from .install import Installer
from .sources import ADDED
from .suggest import Adviser
from .widgets import app_tile, clear, label, paragraph, text_button

ASKING = [("thinking", "Look at what it needs")]
SAVING = [("trying", "Try it with these permissions"), ("building", "Check the whole system"), ("installing", "Install")]
INSTALLING = [("finding", "Find the package"), ("inspecting", "Download it and look inside"), ("thinking", "Choose its permissions"),
              ("trying", "Start it once in its sandbox"), ("building", "Check the whole system"), ("installing", "Install")]


def heading(name, icon, summary, terminal=False):
    """The icon, name and purpose at the top of an app's page."""
    box = Gtk.Box(spacing=16)
    box.append(app_tile(icon, terminal, large=True))
    text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4, valign=Gtk.Align.CENTER, hexpand=True)
    text.append(paragraph(name, ["title-2"]))
    text.append(paragraph(summary))
    box.append(text)
    return box


def link_row(title, text, address, window):
    row = Adw.ActionRow(title=title, subtitle=GLib.markup_escape_text(text), activatable=bool(address))
    if address:
        row.add_suffix(Gtk.Image(icon_name="adw-external-link-symbolic"))
        row.connect("activated", lambda _row: Gtk.UriLauncher(uri=address).launch(window, None, None))
    return row


class AccessRows(Gtk.Box):
    """A switch for everything an app can be allowed; those that matter to
    privacy are in sight, the others behind a row."""

    def __init__(self, info, on_change, reasons=None, button=None):
        """`reasons`: {(kind, name): why} a switch is suggested to change."""
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.info, self.switches = info, {}
        title = Gtk.Box(spacing=8)
        title.append(label("Permissions", ["heading"], margin_start=4, hexpand=True))
        if button:
            title.append(button)
        self.append(title)
        listing = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
        more = Adw.ExpanderRow(title="More", subtitle="Windows, graphics, notifications and the like")
        for one in permissions.known(info):
            why = (reasons or {}).get((one.kind, one.name))
            row = Adw.SwitchRow(title=one.title, subtitle=GLib.markup_escape_text(f"Suggested: {why}" if why else one.text), active=permissions.held(one, info))
            if why:
                more.set_expanded(more.get_expanded() or not one.sensitive)
            row.add_prefix(Gtk.Image(icon_name=one.icon, css_classes=["accent"] if why else []))
            row.connect("notify::active", lambda *_: on_change())
            self.switches[one.kind, one.name] = row
            listing.append(row) if one.sensitive else more.add_row(row)
        listing.append(more)
        self.append(listing)

    def chosen(self):
        """The permissions as the switches have them, in the order they were."""
        chosen = {}
        for kind in ("presets", "folders"):
            on = [name for (of, name), row in self.switches.items() if of == kind and row.get_active()]
            chosen[kind] = [name for name in self.info[kind] if name in on] + [name for name in on if name not in self.info[kind]]
        return chosen

    def changed(self):
        return any(value != self.info[kind] for kind, value in self.chosen().items())


class AppDialog(ChangeDialog):
    def __init__(self, window, status):
        super().__init__(window, status.app.name, SAVING, 700)
        self.status, self.app, self.access, self.rows, self.advice = status, status.app, None, None, None
        self._form()

    def _form(self):
        clear(self.body)
        self.done, self.updater = False, None
        app, status = self.app, self.status
        self.body.append(heading(app.name, app.icon, app.summary, not app.gui))

        facts = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
        if app.unpinned:
            facts.append(Adw.ActionRow(title=f"Version {status.installed}", subtitle="New versions come with system updates"))
            facts.append(link_row("Source", f"nixpkgs, as {app.attribute}", f"https://search.nixos.org/packages?channel=unstable&show={app.attribute}&query={app.attribute}", self.window))
        else:
            state = f"{status.latest} is available" if status.outdated else status.error or "Up to date"
            version = Adw.ActionRow(title=GLib.markup_escape_text(f"Version {status.installed}"), subtitle=GLib.markup_escape_text(state))
            version.add_suffix(text_button("What's New", self._notes, ["flat"]))
            if status.outdated:
                version.add_suffix(text_button("Update", self._update, ["suggested-action"], sensitive=not self.window.busy or self.window.batch))
            facts.append(version)
            repo = getattr(app, "repo", "")
            address = f"https://github.com/{repo}" if repo else app.notes(status.installed)
            facts.append(link_row("Source", f"github.com/{repo}" if repo else address.split("/")[2], address, self.window))
        facts.append(Adw.ActionRow(title="Category", subtitle=app.category))
        self.body.append(facts)

        self.save_button = None
        if app.confined:
            asking = text_button("Suggest…", self._suggest, ["flat"], sensitive=not self.window.busy,
                                 tooltip_text="Claude or Codex says what to allow and what to deny") if ai.available() else None
            self.rows = AccessRows(app.info, self._check_form, self.advice and self.advice.reasons, asking)
            if self.advice:
                self.body.append(paragraph(f"{self.advice.summary} " + ("Look through the switches marked “Suggested”. Nothing changes until you save." if self.advice.reasons
                                                                       else "No changes are suggested."), margin_start=4))
            self.body.append(self.rows)
            if (self.window.repo / ADDED / app.id / "sandbox.nix").exists():
                self.body.append(paragraph("Its sandbox.nix can allow more than these switches show.", ["dim-label", "caption"], margin_start=4))
            if self.access:  # as it was before a failed try
                for (kind, name), row in self.rows.switches.items():
                    row.set_active(name in self.access[kind])
        elif app.added and not app.indirect:
            self.body.append(label("Permissions", ["heading"], margin_start=4))
            free = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
            row = Adw.ActionRow(title="Runs without a sandbox", subtitle="It can use everything you can, your files included. "
                                + ("Terminal programs work this way." if not app.gui else ""))
            row.add_prefix(Gtk.Image(icon_name="dialog-warning-symbolic"))
            free.append(row)
            self.body.append(free)

        if app.added:
            manage = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
            if app.fixable:
                manage.append(self._deed("Something does not work", "Claude or Codex corrects its package", "Fix…", self._fix))
            if not app.indirect:
                manage.append(self._deed("Remove", "Takes it out of your configuration; you decide about its settings", "Remove…", self._remove, ["destructive-action"]))
            if manage.get_first_child():
                self.body.append(manage)

        buttons = []
        if self.rows:
            self.save_button = text_button("Save Permissions", self._save, ["pill", "suggested-action"], sensitive=False)
            buttons.append(self.save_button)
        if app.gui and not app.indirect and shutil.which(app.id):
            buttons.append(text_button("Open", self._open, ["pill"]))
        self._buttons(*buttons)
        self._check_form()

    def _deed(self, title, text, button, handler, classes=("flat",)):
        row = Adw.ActionRow(title=title, subtitle=text)
        row.add_suffix(text_button(button, handler, classes, sensitive=not self.window.busy))
        return row

    def _check_form(self):
        if self.save_button:
            self.save_button.set_sensitive(self.rows.changed() and not self.window.busy)

    def _leave_for(self, dialog):
        self.force_close()
        dialog.present(self.window)

    def _notes(self):
        from .window import NotesDialog
        self._leave_for(NotesDialog(self.window, self.status))

    def _fix(self):
        self._leave_for(FixDialog(self.window, self.app))

    def _update(self):
        self.force_close()
        self.window.show_page("apps")
        self.window.start([self.app])

    def _remove(self):
        self.force_close()
        RemoveDialog(self.window, self.app.id, "").begin()

    def _open(self):
        try:
            Gio.AppInfo.create_from_commandline(shutil.which(self.app.id), self.app.name, Gio.AppInfoCreateFlags.NONE).launch(None, None)
        except GLib.Error as error:
            self.window.toast(f"{self.app.name} did not start: {error.message}")
        self.close()

    def _suggest(self):
        self.access, self.steps_given, self.only_asks = self.rows.chosen(), ASKING, True
        self.run(lambda emit, confirm: Adviser(self.app, self.access, self.window.repo, emit, confirm, control=self.window.new_control(),
                                               assistant=engine.load_choice()), self._suggested)

    def _suggested(self, advice):
        self.advice, self.access = advice, advice.access
        self._form()

    def _save(self):
        self.access, self.steps_given, self.only_asks = self.rows.chosen(), SAVING, False
        self.run(lambda emit, confirm: Fixer(self.app.id, "", self.access, self.window.repo, emit, confirm, privileged=(engine.PKEXEC,),
                                             control=self.window.new_control()), self._saved)

    def _after_failure(self):
        return (text_button("Back", self._form, ["pill"]),)

    def _saved(self, result):
        name, next_boot = result
        self.body.append(paragraph(f"The permissions of {name} are changed.", ["title-2"], margin_top=6))
        self.body.append(paragraph("Restart the computer to apply them." if next_boot else "Close and open it to apply them."))
        self._buttons(text_button("Done", self.close, ["pill", "suggested-action"]))


class PackageDialog(ChangeDialog):
    """The page of a package that is not installed yet."""

    def __init__(self, window, package):
        super().__init__(window, package.name, INSTALLING, 620)
        self.package, self.sandbox, self.advised = package, True, True
        self._form()

    def _form(self):
        clear(self.body)
        self.done, self.updater = False, None
        package = self.package
        self.body.append(heading(package.name, package.name, package.summary or "No description", True))
        facts = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
        facts.append(Adw.ActionRow(title=GLib.markup_escape_text(f"Version {package.version or 'unknown'}"), subtitle="Your configuration can have a slightly older or newer one"))
        facts.append(link_row("Website", package.homepage or "none", package.homepage if package.homepage.startswith("https://") or package.homepage.startswith("http://") else "", self.window))
        facts.append(Adw.ActionRow(title="License", subtitle="Free software" if package.free else "Not free software"))
        self.confined = Adw.SwitchRow(title="Sandbox", active=self.sandbox,
                                      subtitle="If it has a window, it gets only the permissions you see before you agree. Terminal programs run without one")
        facts.append(self.confined)
        self.asked = Adw.SwitchRow(title="Suggest permissions", active=self.advised, visible=bool(ai.available()),
                                   subtitle="Claude or Codex chooses what this app needs. Otherwise it gets the usual ones; you can change them later")
        self.confined.bind_property("active", self.asked, "sensitive", GObject.BindingFlags.SYNC_CREATE)
        facts.append(self.asked)
        self.body.append(facts)
        where = shutil.which(package.command) if package.command else None
        if where:
            self.body.append(paragraph(f"You already have a command called {package.command}, perhaps from another part of your configuration.", ["dim-label", "caption"]))
        self._buttons(text_button("Install", self._install, ["pill", "suggested-action"], sensitive=not self.window.busy))

    def _install(self):
        self.sandbox, self.advised = self.confined.get_active(), self.asked.get_active()
        assistant = engine.load_choice() if self.sandbox and self.advised else None
        self.steps_given = [step for step in INSTALLING if self.sandbox or step[0] not in ("thinking", "trying")]
        self.steps_given = [step for step in self.steps_given if assistant or step[0] != "thinking"]
        self.run(lambda emit, confirm: Installer(self.package.attribute, self.window.repo, emit, confirm, sandbox=self.sandbox, privileged=(engine.PKEXEC,),
                                                 control=self.window.new_control(), assistant=assistant), self._installed)

    def _after_failure(self):
        return (text_button("Back", self._form, ["pill"]),)

    def _installed(self, result):
        name, command, next_boot = result
        self.body.append(paragraph(f"{name} is installed.", ["title-2"], margin_top=6))
        how = f"Type {command} in a terminal to use it." if command else "Open it from the app launcher."
        self.body.append(paragraph(("Restart the computer first. " if next_boot else "") + how))
        self._buttons(text_button("Done", self.close, ["pill", "suggested-action"]))
