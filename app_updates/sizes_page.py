"""The Sizes page: what takes the space, as a list and as rings."""

import math
import threading

from gi.repository import Adw, Gdk, Gio, GLib, GObject, Graphene, Gsk, Gtk, Pango

from . import sizes
from .cli import human_size
from .change_dialog import RemoveDialog
from .widgets import clear, hero, icon_button, label, page_box, text_button

# One fixed order that neighbours stay distinguishable in, also for
# colour-blind readers. Everything after the eighth is grey.
LIGHT = ["#257de0", "#f47230", "#00b894", "#f2a600", "#ee7fac", "#008a17", "#6a4ce2", "#ec4647"]
DARK = ["#338ced", "#e76624", "#00a888", "#d28e05", "#e24d8b", "#0aac23", "#9887ef", "#eb6263"]
GREY = "#8a8a8a"
RINGS = 5
SMALLEST = 0.012  # radians; thinner slices are left out


def is_dark():
    return Adw.StyleManager.get_default().get_dark()


def rgba(text, fade=0.0):
    """A colour, faded towards the background for the outer rings."""
    color, back = Gdk.RGBA(), 0.1 if is_dark() else 1.0
    color.parse(text)
    for name in ("red", "green", "blue"):
        setattr(color, name, getattr(color, name) * (1 - fade) + back * fade)
    return color


def is_group(part):
    return part.node.id in (sizes.ROOT, sizes.SHARED, sizes.NIXOS)


def slots(root):
    """{part: colour number} of a part's direct children, None for grey."""
    named = [part for part in root.parts if not is_group(part)]
    return {**dict.fromkeys(root.parts), **{part: number for number, part in enumerate(named[:len(DARK)])}}


def paint(slot, fade=0.0):
    return rgba(GREY if slot is None else (DARK if is_dark() else LIGHT)[slot], fade)


class Rings(Gtk.Widget):
    """Each ring holds the dependencies of the ring inside it."""

    def __init__(self, on_open, on_up):
        super().__init__(hexpand=True, vexpand=True, has_tooltip=True, accessible_role=Gtk.AccessibleRole.IMG,
                         width_request=200, height_request=200)
        self.root, self.slices, self.hovered = None, [], None
        self.on_open, self.on_up = on_open, on_up
        motion = Gtk.EventControllerMotion()
        motion.connect("motion", lambda _motion, x, y: self._hover(self._at(x, y)))
        motion.connect("leave", lambda _motion: self._hover(None))
        click = Gtk.GestureClick()
        click.connect("released", self._clicked)
        self.add_controller(motion)
        self.add_controller(click)
        self.connect("query-tooltip", self._tooltip)
        Adw.StyleManager.get_default().connect("notify::dark", lambda *_: self.queue_draw())

    def show(self, root):
        self.root, self.slices, self.hovered = root, [], None
        if root and root.size:
            colors = slots(root)
            self._lay_out(root, 0.0, math.tau, 1, colors)
        self.update_property([Gtk.AccessibleProperty.LABEL], [f"Sizes of the parts of {root.node.name}; the list has the same numbers"])
        self.queue_draw()

    def _lay_out(self, part, start, sweep, ring, colors, slot=None):
        """slices: (part, ring, start angle, sweep, colour number)."""
        for child in part.parts:
            angle = sweep * child.size / part.size if part.size else 0
            if angle < SMALLEST:
                break  # the rest is smaller still
            color = colors[child] if ring == 1 else slot
            self.slices.append((child, ring, start, angle, color))
            if ring < RINGS:
                self._lay_out(child, start, angle, ring + 1, colors, color)
            start += angle

    def _geometry(self):
        """(centre x, centre y, radius of the hole, width of a ring)"""
        width, height = self.get_width(), self.get_height()
        radius = max(40, min(width, height) / 2 - 8)
        return width / 2, height / 2, radius * 0.32, radius * 0.68 / RINGS

    def do_snapshot(self, snapshot):
        if not self.root:
            return
        x, y, hole, thick = self._geometry()
        for part, ring, start, angle, slot in self.slices:
            fade = 0.13 * (ring - 1)
            if part is self.hovered:
                fade = max(0.0, fade - 0.25)
            elif self.hovered:
                fade = min(0.8, fade + 0.2)
            path = self._slice(x, y, hole + (ring - 1) * thick, thick, start, angle)
            snapshot.append_fill(path, Gsk.FillRule.EVEN_ODD, paint(slot, fade))
        shown = self.hovered or self.root
        ink = self.get_color()
        name = f"{shown.node.name} {shown.node.version}".strip()
        self._text(snapshot, human_size(shown.size) or "0 MB", x, y - hole * 0.16, hole * 1.7, ink, 1.35, Pango.Weight.BOLD)
        self._text(snapshot, name, x, y + hole * 0.28, hole * 1.6, ink, 0.85, Pango.Weight.NORMAL)

    @staticmethod
    def _slice(x, y, inner, thick, start, angle):
        """A ring segment with a gap of two pixels to its neighbours."""
        builder, outer = Gsk.PathBuilder(), inner + thick - 1
        inner += 1
        if angle > math.tau - 0.001:
            for radius in (outer, inner):
                builder.add_circle(Graphene.Point().init(x, y), radius)
            return builder.to_path()

        def point(radius, at):
            return x + radius * math.cos(at), y + radius * math.sin(at)

        # Starts at the top and goes round clockwise.
        start -= math.pi / 2
        gaps = [min(1 / radius, angle * 0.3) for radius in (outer, inner)]
        (a, b), (c, d) = [(start + gap, start + angle - gap) for gap in gaps]
        builder.move_to(*point(outer, a))
        builder.svg_arc_to(outer, outer, 0, b - a > math.pi, True, *point(outer, b))
        builder.line_to(*point(inner, d))
        builder.svg_arc_to(inner, inner, 0, d - c > math.pi, False, *point(inner, c))
        builder.close()
        return builder.to_path()

    def _text(self, snapshot, text, x, y, width, color, scale, weight):
        layout = self.create_pango_layout(text)
        font = self.get_pango_context().get_font_description().copy()
        font.set_size(int(font.get_size() * scale))
        font.set_weight(weight)
        layout.set_font_description(font)
        layout.set_width(int(width * Pango.SCALE))
        layout.set_ellipsize(Pango.EllipsizeMode.END)
        layout.set_alignment(Pango.Alignment.CENTER)
        while layout.is_ellipsized() and font.get_size() > 8 * Pango.SCALE:  # a small ring gets small text
            font.set_size(int(font.get_size() * 0.9))
            layout.set_font_description(font)
        _, height = layout.get_pixel_size()
        snapshot.save()
        snapshot.translate(Graphene.Point().init(x - width / 2, y - height / 2))
        snapshot.append_layout(layout, color)
        snapshot.restore()

    def _at(self, at_x, at_y):
        """The part under a point; the root for the hole."""
        if not self.root:
            return None
        x, y, hole, thick = self._geometry()
        distance = math.hypot(at_x - x, at_y - y)
        if distance < hole:
            return self.root
        ring = int((distance - hole) / thick) + 1
        angle = (math.atan2(at_y - y, at_x - x) + math.pi / 2) % math.tau
        return next((part for part, at, start, sweep, _slot in self.slices if at == ring and start <= angle < start + sweep), None)

    def _hover(self, part):
        part = None if part is self.root else part
        if part is not self.hovered:
            self.hovered = part
            self.set_cursor_from_name("pointer" if part else None)
            self.queue_draw()

    def _clicked(self, _gesture, _count, x, y):
        part = self._at(x, y)
        if part is self.root:
            self.on_up()
        elif part:
            self.on_open(part)

    def _tooltip(self, _widget, x, y, _keyboard, tooltip):
        part = self._at(x, y)
        if not part or part is self.root:
            return False
        tooltip.set_text(f"{part.node.name} {part.node.version}".strip()
                         + f"\n{human_size(part.size) or 'Under 1 MB'}, {part.size / self.root.size:.1%}")
        return True


class Item(GObject.Object):
    """A row of the list."""

    def __init__(self, part, share, slot, full, itself=False):
        super().__init__()
        self.part, self.share, self.slot, self.full, self.itself = part, share, slot, full, itself
        self.size = part.node.own if itself else part.size


class SizesPage(Gtk.Box):
    def __init__(self, window):
        super().__init__(orientation=Gtk.Orientation.VERTICAL)
        self.window, self.loaded, self.loading = window, False, False
        self.data = self.top = self.root = self.system = None
        self.history = []

        self.head = Gtk.Box(spacing=8, margin_top=6, margin_bottom=10, margin_start=12, margin_end=16)
        self.back = icon_button("go-previous-symbolic", "Back", lambda _button: self._up())
        self.titles = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, hexpand=True)
        self.search = Gtk.SearchEntry(placeholder_text="Find a package", valign=Gtk.Align.CENTER, width_chars=16)
        self.search.connect("search-changed", lambda _entry: self._fill())
        for widget in (self.back, self.titles, self.search):
            self.head.append(widget)

        self.rings = Rings(self.open, self._up)
        self.rings.set_margin_end(12)
        self.view = self._list()
        listing = Gtk.ScrolledWindow(child=self.view, hexpand=True, vexpand=True, hscrollbar_policy=Gtk.PolicyType.NEVER)
        self.split = Gtk.Box(spacing=12, homogeneous=True, vexpand=True)
        self.split.append(listing)
        self.split.append(self.rings)

        content = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        for widget in (self.head, self.split):
            content.append(widget)
        self.message = page_box()
        self.stack = Gtk.Stack(vexpand=True)
        self.stack.add_named(self.message, "message")
        self.stack.add_named(content, "sizes")
        self.append(self.stack)

    # ── The list ─────────────────────────────────────────────

    def _list(self):
        self.items = Gio.ListStore(item_type=Item)
        self.tree = Gtk.TreeListModel.new(self.items, False, False, self._below)
        view = Gtk.ColumnView(single_click_activate=True, css_classes=["sizes"])
        view.update_property([Gtk.AccessibleProperty.LABEL], ["Packages and their sizes"])

        def column(title, setup, bind, key, expand=False):
            factory = Gtk.SignalListItemFactory()
            factory.connect("setup", lambda _factory, cell: cell.set_child(setup()))
            factory.connect("bind", lambda _factory, cell: bind(cell.get_child(), cell.get_item()))
            made = Gtk.ColumnViewColumn(title=title, factory=factory, expand=expand)
            made.set_sorter(Gtk.CustomSorter.new(lambda a, b, _data: (key(a) > key(b)) - (key(a) < key(b)), None))
            view.append_column(made)
            return made

        def name_cell():
            box = Gtk.Box(spacing=8)
            box.append(Share())
            box.append(label("", hexpand=True))
            box.append(label("", ["dim-label", "numbers"]))
            return Gtk.TreeExpander(child=box)

        def bind_name(expander, row):
            item = row.get_item()
            expander.set_list_row(row)
            share = expander.get_child().get_first_child()
            name = share.get_next_sibling()
            share.show(item.share, item.slot)
            name.set_label("Its own files" if item.itself else item.part.node.name)
            name.set_tooltip_text(f"{item.part.node.name} {item.part.node.version}".strip())
            name.get_next_sibling().set_label("" if item.itself else item.part.node.version[:18])

        def number():
            return Gtk.Label(xalign=1, css_classes=["numbers"], margin_end=10)

        column("Package", name_cell, bind_name, lambda item: item.part.node.name.lower(), expand=True)
        column("Size", number, lambda cell, row: cell.set_label(self._human(row.get_item().size)), lambda item: item.size)
        column("With shared", number, lambda cell, row: cell.set_label(self._human(row.get_item().full)), lambda item: item.full or 0)
        sorter = Gtk.TreeListRowSorter.new(view.get_sorter())
        view.set_model(Gtk.NoSelection(model=Gtk.SortListModel(model=self.tree, sorter=sorter)))
        view.connect("activate", lambda _view, position: self._activated(view.get_model().get_item(position).get_item()))
        return view

    @staticmethod
    def _human(size):
        if size is None:
            return ""
        return human_size(size) if size >= 1_000_000 else f"{size / 1000:.0f} kB"

    def _item(self, part, whole, slot):
        full = None if is_group(part) else self.data.full(part.node.id)
        return Item(part, part.size / whole if whole else 0, slot, full)

    def _below(self, item):
        """The rows below a row, or None when it needs nothing of its own."""
        if item.itself or not item.part.parts:
            return None
        rows = Gio.ListStore(item_type=Item)
        rows.splice(0, 0, [self._item(part, item.part.size, item.slot) for part in item.part.parts])
        return rows

    def _activated(self, item):
        if not item.itself:
            self.open(item.part)

    def _fill(self):
        if not self.root:
            return
        query = self.search.get_text().strip().lower()
        if query:
            found = [sizes.Part(node, self.alone.get(name, node.own)) for name, node in self.data.nodes.items() if query in node.name.lower()]
            found.sort(key=lambda part: (not part.node.app, -part.size))
            rows = [Item(part, part.size / self.top.size, None, self.data.full(part.node.id)) for part in found[:300]]
        else:
            colors = slots(self.root)
            rows = [self._item(part, self.root.size, colors[part]) for part in self.root.parts]
            own = self.root.node.own
            if own and rows:
                rows.append(Item(self.root, own / self.root.size, None, None, itself=True))
                rows.sort(key=lambda item: -item.size)
        self.items.splice(0, self.items.get_n_items(), rows)
        self.view.scroll_to(0, None, Gtk.ListScrollFlags.NONE, None) if rows else None

    # ── Moving around ────────────────────────────────────────

    def open(self, part):
        if part is self.root:
            return
        self.history.append(self.root)
        self._show(part if is_group(part) else self._inside(part.node.id))

    def _inside(self, name):
        """An app shows what only it needs next to one group of what it
        shares; any other package shows all it needs."""
        part = self.places.get(name)
        return self.data.inside(part) if part and part.node.app else self.data.tree(name)

    def _up(self):
        if self.search.get_text():
            self.search.set_text("")
        elif self.history:
            self._show(self.history.pop())

    def _show(self, root):
        self.root = root
        self._title()
        self.rings.show(root)
        if self.search.get_text():
            self.search.set_text("")  # fills the list
        self._fill()

    def _title(self):
        root, node = self.root, self.root.node
        clear(self.titles)
        self.back.set_visible(bool(self.history))
        if node.id == sizes.ROOT:
            title = f"{human_size(root.size)} installed"
            text = (f"{len(self.data.apps)} apps and tools. Size counts what only that app needs; "
                    "With shared adds what other apps need too. Click one to look inside.")
        elif is_group(root):
            title = f"{node.name}: {human_size(root.size)}"
            text = ("Packages that more than one app needs, so removing one app does not free them."
                    if node.id == sizes.SHARED else "The kernel, services and settings, without the apps.")
        else:
            title = f"{node.name} {node.version}".strip()
            only = self.alone.get(node.id)
            if node.app and only is not None:
                text = f"{self._human(only)} is only for this app."
                if root.size - only > 1_000_000:
                    text += (f" It also uses {self._human(root.size - only)} that other apps or NixOS need too. "
                             "That part is on the disk once, so removing this app does not free it.")
            else:
                text = f"{self._human(root.size)} with everything it needs"
                if only is not None and only < root.size:
                    text += f", {self._human(only)} of it only for this package"
                text += "."
            text += " " + self._why(node)
        self.titles.append(hero(title, text))
        self._remove_button(node)

    def _remove_button(self, node):
        """For an app: a button that says how much space it frees."""
        if not node.app or node.id not in self.data.nodes:
            return
        frees = self.alone.get(node.id, 0)
        button = text_button(f"Remove · frees {self._human(frees)}" if frees > 1_000_000 else "Remove",
                             lambda: RemoveDialog(self.window, node.name, node.id).begin(),
                             sensitive=not self.window.busy, halign=Gtk.Align.START, margin_start=4)
        button.set_tooltip_text("Takes it out of your configuration. You see the changes before anything happens.")
        self.titles.append(button)

    def set_busy(self, _busy):
        if self.root and self.root.node.app:
            self._title()

    def _why(self, node):
        users = self.data.used_by(node.id)
        if not users:
            return "No other app uses it." if node.app else "NixOS itself uses it."
        names = list(dict.fromkeys(user.name for user in users))
        more = f" and {len(names) - 6} more" if len(names) > 6 else ""
        return f"Used by {', '.join(names[:6])}{more}."

    # ── Loading ──────────────────────────────────────────────

    def refresh(self):
        self.loaded = True
        if self.loading:
            return
        self.loading = True
        if not self.root:
            self._tell("Measuring the installed apps…", "")

        def work():
            try:
                if self.root and str(sizes.SYSTEM.resolve()) == self.system:
                    result = None  # an installed system never changes
                else:
                    data, system = sizes.load()
                    result = data, data.overview(system), system
            except Exception as error:
                result = error
            GLib.idle_add(self._loaded, result)

        threading.Thread(target=work, daemon=True).start()

    def _tell(self, title, text):
        clear(self.message)
        self.message.append(hero(title, text))
        self.stack.set_visible_child_name("message")

    def _loaded(self, result):
        self.loading = False
        if isinstance(result, Exception):
            self._tell("Could not measure the installed apps", str(result))
            return
        if not result:
            return
        self.data, self.top, self.system = result
        self.places, stack = {}, [self.top]
        while stack:
            part = stack.pop()
            self.places[part.node.id] = part
            stack.extend(part.parts)
        self.alone = {name: part.size for name, part in self.places.items()}
        self.history = []
        self._show(self.top)
        self.stack.set_visible_child_name("sizes")


class Share(Gtk.Widget):
    """A small bar with the share of the whole; its colour is the ring's."""

    def __init__(self):
        super().__init__(width_request=52, height_request=8, valign=Gtk.Align.CENTER, accessible_role=Gtk.AccessibleRole.PRESENTATION)
        self.share, self.slot = 0.0, None

    def show(self, share, slot):
        self.share, self.slot = share, slot
        self.set_tooltip_text(f"{share:.1%}")
        self.queue_draw()

    def do_snapshot(self, snapshot):
        width, height = self.get_width(), self.get_height()
        track = self.get_color()
        track.alpha = 0.12
        for length, color in ((width, track), (max(2, width * min(1, self.share)), paint(self.slot))):
            shape = Gsk.RoundedRect()
            shape.init_from_rect(Graphene.Rect().init(0, 0, length, height), min(3, length / 2))
            snapshot.push_rounded_clip(shape)
            snapshot.append_color(color, Graphene.Rect().init(0, 0, length, height))
            snapshot.pop()
