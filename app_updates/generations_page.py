"""The Generations page: every installed system version, and deleting some."""

from gi.repository import Adw, Gtk, Pango

from . import cleanup, generations, history
from .clean_page import CleaningPage
from .cli import human_size
from .engine import state_path
from .widgets import hero, label, paragraph, text_button


def frees(size):
    return f"frees {human_size(size)}" if size >= 1_000_000 else "frees almost nothing"


def many(count):
    return f"{count} generation{'s' if count != 1 else ''}"


def warning(numbers, usage, only_used_stay):
    """What the user agrees to."""
    (_, size), (_, unused) = usage.freed(numbers), usage.unused
    parts = [f"This deletes {'generation' if len(numbers) == 1 else 'generations'} {generations.spans(numbers)}. "
             f"You can no longer go back to {'it' if len(numbers) == 1 else 'them'}."]
    if only_used_stay:
        parts.append("Only the generation in use stays, so there is nothing to go back to if the system stops working.")
    space = f"About {human_size(size)} comes free" if size >= 1_000_000 else "This alone frees almost nothing"
    if unused >= 1_000_000:
        space += f", plus {human_size(unused)} of packages that nothing uses any more"
    return "\n\n".join([*parts, space + "."])


class GenerationsPage(CleaningPage):
    looking = ("Looking at your generations…", "This takes a few seconds")

    def __init__(self, window):
        super().__init__(window)
        self.checks = {}
        self.chosen = label(classes=["app-name", "numbers"])
        self.delete = text_button("Delete…", self._confirm, ["destructive-action"])
        self.bar = Gtk.ActionBar(revealed=False)
        self.bar.pack_start(self.chosen)
        self.bar.pack_end(self.delete)
        self.bar.pack_end(text_button("Clear", lambda: self._select(()), ["flat"]))
        self.append(self.bar)

    def find(self):
        titles = {event.after: event.title for event in reversed(history.load(state_path())) if event.after}
        return generations.listed(), generations.measured(), titles, cleanup.old_generations()

    def show_items(self, items):
        found, usage, titles, old = items
        before, self.checks = self.selected, {}
        free = [generation.number for generation in found if generation.free]
        size = usage.freed(free)[1]
        subtitle = (f"Deleting all {len(free)} that are not in use frees {human_size(size)}" if len(free) > 1 and size >= 1_000_000
                    else "You can start any of them from the boot menu" if free else "Only the one in use is left")
        buttons = [text_button("Select Old", lambda: self._select(old), tooltip_text=f"All but the newest {cleanup.KEEP_GENERATIONS}")] if old else []
        self.box.append(hero(many(len(found)), subtitle, *buttons))
        listing = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
        for generation in found:
            listing.append(self._row(generation, usage, titles.get(str(generation.path), "")))
        self.box.append(listing)
        self.box.append(paragraph("Generations share most of their packages, so one alone frees little and several together free more than their sum. "
                                  "Sizes are before disk compression.", margin_start=4))
        self._select(before)

    def _row(self, generation, usage, title):
        number = generation.number
        about = [title, generation.system, generation.kernel and f"Linux {generation.kernel}"]
        row = Adw.ActionRow(use_markup=False, title=f"{number} · {generations.day(generation.time)}", subtitle=" · ".join(filter(None, about)))
        check = Gtk.CheckButton(valign=Gtk.Align.CENTER, sensitive=generation.free)
        check.update_property([Gtk.AccessibleProperty.LABEL], [f"Select generation {number}"])
        row.add_prefix(check)
        if generation.free:
            check.connect("toggled", lambda _check: self._selected())
            row.set_activatable_widget(check)
            self.checks[number] = check
        whole_text = {"xalign": 1, "ellipsize": Pango.EllipsizeMode.NONE}
        sizes = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2, valign=Gtk.Align.CENTER)
        if generation.free:
            sizes.append(label(frees(usage.freed([number])[1]), ["numbers"], **whole_text))
        else:
            sizes.append(label(generation.state, ["version-new"], **whole_text, tooltip_text="In use, so it cannot be deleted"))
        if whole := usage.whole.get(number):
            sizes.append(label(f"{human_size(whole)} in total", ["caption", "dim-label", "numbers"], **whole_text,
                               tooltip_text="With all its packages, also the ones other generations share"))
        row.add_suffix(sizes)
        return row

    @property
    def selected(self):
        return [number for number, check in self.checks.items() if check.get_active()]

    def _select(self, numbers):
        for number, check in self.checks.items():
            check.set_active(number in numbers)
        self._selected()

    def _selected(self):
        numbers = self.selected
        if numbers and self.items:
            self.chosen.set_label(f"{len(numbers)} selected · {frees(self.items[1].freed(numbers)[1])}")
        self.bar.set_revealed(bool(numbers) and not self.working)

    def set_busy(self, busy):
        self.delete.set_sensitive(not busy)

    def _confirm(self):
        numbers = self.selected
        if not numbers or not self.items:
            return
        found, usage, *_ = self.items
        packages = usage.freed(numbers)[0] + usage.unused[0]
        text = warning(numbers, usage, len(numbers) == len(self.checks))
        item = cleanup.Item("versions", many(len(numbers)), "", text, targets=numbers, count=packages)
        self.window.dialog(f"Delete {many(len(numbers))}?", text, "Delete", destructive=True,
                           on_answer=lambda yes: yes and self.clean(item, f"Deleting {many(len(numbers))}"))

    def clean(self, item, heading):
        super().clean(item, heading)
        if self.working:
            self.checks = {}
            self._selected()
