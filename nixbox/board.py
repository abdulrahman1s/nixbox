"""The board of a system update: one square for every package.

They are in groups, the largest packages first and with the largest squares: a
hundred packages are most of a download, thousands are next to nothing. A finished
download is greener the larger the package; what was built here is violet. A
square at work is a small glass that fills up with what was downloaded.
"""

import math
import time

from gi.repository import Gdk, Graphene, Gsk, Gtk, Pango

from . import origins
from .cli import human_size
from .sizes_page import is_dark
from .widgets import label, paragraph

GREEN = {True: ["#0e4429", "#006d32", "#26a641", "#39d353"], False: ["#9be9a8", "#40c463", "#30a14e", "#216e39"]}
BUILT = {True: "#9887ef", False: "#6a4ce2"}
ACTIVE = {True: "#338ced", False: "#257de0"}
LEVELS = (1e6, 10e6, 60e6)  # bytes; where the next shade begins
MEDIUM, BIG = LEVELS[:2]  # bytes; where a group begins
# Size of a square with its gap, by how many the group has.
PITCHES = {"big": ((200, 22), (500, 16), (math.inf, 12)), "medium": ((400, 15), (1000, 12), (math.inf, 9)),
           "small": ((200, 14), (800, 10), (math.inf, 8))}
HEADING, SPACE = 24, 14  # height of a group's title, and the room above it
FRAMES = 24  # a second; more is not visible in a slow pulse
FLASH = 0.7  # seconds a square stays bright after it is finished
WAITING, WORKING, DONE = "waiting", "working", "done"


def color(text, alpha=1.0):
    found = Gdk.RGBA()
    found.parse(text)
    found.alpha = alpha
    return found


def level(size):
    return sum(size >= limit for limit in LEVELS)


class Piece:
    def __init__(self, path, name, size, build, details=None):
        self.path, self.name, self.size, self.build, self.details = path, name, size, build, details or {}
        self.state, self.fraction, self.started, self.finished = WAITING, 0.0, 0.0, 0.0
        self.liquid = 0.0  # how full it is drawn; follows `fraction` smoothly
        self.origin = None  # known a moment after the board is shown

    def describe(self):
        """[lines] of the tooltip below the name."""
        lines = origins.describe(self.origin) if self.origin else []
        now, size, host = time.monotonic(), human_size(self.size), self.details.get("host")
        took = lasted((self.finished if self.state == DONE else now) - self.started) if self.started else ""
        if self.build:
            lines.append({WAITING: "Waiting to be built here", WORKING: f"Building here for {took}",
                          DONE: f"Built here in {took}" if took else "Built here"}[self.state])
        else:
            source = f" from {host}" if host else ""
            lines.append({WAITING: f"{size or 'Nothing'} to download{source}",
                          WORKING: f"Downloading {human_size(self.size * self.fraction) or '0 MB'} of {size} ({self.fraction:.0%}){source}",
                          DONE: f"Downloaded {size}{source}" + (f" in {took}" if took else "")}[self.state])
            if self.details.get("unpacked"):
                lines.append(f"{human_size(self.details['unpacked'])} on the disk")
        return lines


def lasted(seconds):
    return f"{seconds:.0f} s" if seconds < 60 else f"{seconds // 60:.0f} min {seconds % 60:.0f} s"


class Group:
    """Squares of one kind, row by row below a title."""

    def __init__(self, title, note, kind, pieces):
        self.title, self.note, self.pieces, self.done = title, note, pieces, 0
        self.pitch = next(size for limit, size in PITCHES[kind] if len(pieces) <= limit)
        self.size = sum(piece.size for piece in pieces)
        self.top, self.across, self.lines = 0, 1, {}  # position, squares in a row, finished drawings of rows

    @property
    def rows(self):
        return math.ceil(len(self.pieces) / self.across)

    def count(self):
        size = f" · {human_size(self.size)}" if self.size else ""
        return f"{self.done:,} of {len(self.pieces):,}{size}"


def grouped(pieces):
    loads, builds = sorted((piece for piece in pieces if not piece.build), key=lambda piece: -piece.size), [piece for piece in pieces if piece.build]
    found = [Group("Big", "10 MB and more", "big", [piece for piece in loads if piece.size >= BIG]),
             Group("Medium", "1 to 10 MB", "medium", [piece for piece in loads if MEDIUM <= piece.size < BIG]),
             Group("Small", "less than 1 MB", "small", [piece for piece in loads if piece.size < MEDIUM]),
             Group("Built here", "not on any server", "medium", builds)]
    return [group for group in found if group.pieces]


class Tip(Gtk.Box):
    """What the square under the pointer is. A GTK tooltip only comes up after
    a moment in which nothing on the page changes, so never during an update.
    It belongs on top of the page, as an overlay."""

    def __init__(self):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=2, css_classes=["board-tip"], visible=False,
                         can_target=False, halign=Gtk.Align.START, valign=Gtk.Align.START)
        self.name = label("", ["app-name"], max_width_chars=44)
        self.lines = paragraph("", ["caption", "numbers"], max_width_chars=44)
        self.append(self.name)
        self.append(self.lines)

    def show(self, piece):
        self.name.set_label(piece.origin.name if piece.origin else piece.name)
        self.lines.set_label("\n".join(piece.describe()))
        self.set_visible(True)

    def place(self, area):
        """Next to `area` of the overlay, on the side with room for it."""
        page = self.get_parent()
        # GTK counts the margins, which are where the tip is now, as its size.
        start, above = self.get_margin_start(), self.get_margin_top()
        width = self.measure(Gtk.Orientation.HORIZONTAL, -1)[1] - start
        height = self.measure(Gtk.Orientation.VERTICAL, width + start)[1] - above
        left, top = area.get_x() + area.get_width() + 10, area.get_y() + area.get_height() + 10
        if left + width > page.get_width():
            left = area.get_x() - width - 10
        if top + height > page.get_height():
            top = area.get_y() - height - 10
        self.set_margin_start(max(0, int(left)))
        self.set_margin_top(max(0, int(top)))


class Board(Gtk.Widget):
    """There can be thousands of squares and only a few change at a time. The
    resting ones are kept as one drawing per row; only the ones at work
    and the ones just finished are drawn anew."""

    def __init__(self):
        super().__init__(hexpand=True, accessible_role=Gtk.AccessibleRole.IMG)
        self.tip, self.ticking, self.drawn, self.poured = Tip(), 0, 0.0, 0.0
        self.show([])
        pointer = Gtk.EventControllerMotion()
        pointer.connect("motion", lambda _pointer, x, y: self._point(self._at(x, y)))
        pointer.connect("leave", lambda _pointer: self._point(None))
        self.add_controller(pointer)

    def show(self, items):
        """items: [(path, name, bytes, built here, details)]"""
        self.pieces = [Piece(*item) for item in items]
        self.by_path = {piece.path: piece for piece in self.pieces}
        self.groups = grouped(self.pieces)
        self.place = {piece: (group, number) for group in self.groups for number, piece in enumerate(group.pieces)}
        self.active, self.fresh, self.done = {}, {}, 0  # the first two keep their order
        self.look = None  # what the finished drawings were made for
        self.pointed = None
        self.tip.set_visible(False)
        self.queue_resize()

    def update(self, path, state, fraction=0.0, flash=True):
        piece = self.by_path.get(path)
        if not piece or piece.state == DONE:
            return
        if state == WORKING:
            if not piece.started:
                piece.started = time.monotonic()
            self.active[piece] = True
        piece.state, piece.fraction = state, fraction
        if state == DONE:
            piece.finished = time.monotonic()
            self.active.pop(piece, None)
            self.done += 1
            group, number = self.place[piece]
            group.done += 1
            group.lines.pop(number // group.across, None)
            if flash:
                self.fresh[piece] = True
        self._animate()

    def explain(self, found):
        """found: {path: Origin}"""
        for piece in self.pieces:
            piece.origin = found.get(piece.path)
        self.refresh()

    def finish(self, build=None):
        """Mark everything done, or only what is (not) built here."""
        for piece in self.pieces:
            if build is None or piece.build == build:
                self.update(piece.path, DONE, flash=False)

    @property
    def working(self):
        return [piece.name for piece in self.active]

    # ── Pointing at a square ─────────────────────────────────

    def _at(self, x, y):
        for group in self.groups:
            column, row = int(x // group.pitch), int((y - group.top) // group.pitch)
            number = row * group.across + column
            if 0 <= column < group.across and row >= 0 and number < len(group.pieces):
                return group.pieces[number]
            if y < group.top:
                break
        return None

    def _point(self, piece):
        if piece is not self.pointed:
            self.pointed = piece
            self.refresh()
            self.queue_draw()
        if piece:  # also when the page scrolled below the pointer
            x, y, side = self._spot(piece)
            corner = Graphene.Point().init(x, y)
            found, corner = self.compute_point(self.tip.get_parent(), corner) if self.tip.get_parent() else (False, None)
            if found:
                self.tip.place(Graphene.Rect().init(corner.x, corner.y, side, side))

    def refresh(self):
        """Bring the numbers next to the pointer up to date."""
        if self.pointed:
            self.tip.show(self.pointed)
        else:
            self.tip.set_visible(False)

    # ── Drawing ──────────────────────────────────────────────

    def _arrange(self, width):
        """Place the groups below each other; returns the height."""
        height = 0
        for group in self.groups:
            across = max(1, int((width + group.pitch * 0.18) // group.pitch))
            if across != group.across:
                group.across, group.lines = across, {}
            group.top = height + HEADING
            height = group.top + group.rows * group.pitch + SPACE
        return max(0, height - SPACE)

    def _spot(self, piece):
        """(x, y, side) of a square."""
        group, number = self.place[piece]
        row, column = divmod(number, group.across)
        return column * group.pitch, group.top + row * group.pitch, group.pitch - max(1.5, group.pitch * 0.18)

    def do_get_request_mode(self):
        return Gtk.SizeRequestMode.HEIGHT_FOR_WIDTH

    def do_measure(self, orientation, for_size):
        if orientation == Gtk.Orientation.HORIZONTAL:
            return 200, 480, -1, -1
        width = self.get_width()
        height = math.ceil(self._arrange(for_size if for_size > 0 else width or 480))
        if width and width != for_size:
            self._arrange(width)  # only asked what another width would take
        return height, height, -1, -1

    def do_size_allocate(self, width, _height, _baseline):
        self._arrange(width)

    def do_snapshot(self, snapshot):
        if not self.pieces:
            return
        dark, now, text = is_dark(), time.monotonic(), self.get_color()
        empty = text.copy()
        empty.alpha = 0.09
        look = dark, text.to_string()
        if look != self.look:
            self.look = look
            for group in self.groups:
                group.lines = {}
        for group in self.groups:
            self._heading(snapshot, group, text)
            for row in range(group.rows):
                if row not in group.lines:
                    group.lines[row] = self._line(group.pieces[row * group.across:(row + 1) * group.across], dark, empty)
                snapshot.append_node(group.lines[row])
        follow, self.poured = min(1, (now - self.poured) * 5), now
        for piece in self.active:
            # Nix does not say how far a build is, so its liquid only sways.
            level = piece.fraction if not piece.build else 0.5 + 0.2 * math.sin(now * 2 + self.place[piece][1])
            piece.liquid += (level - piece.liquid) * follow
            self._glass(snapshot, *self._spot(piece), piece.liquid, now * 4 + self.place[piece][1], color(ACTIVE[dark]))
        for piece in self.fresh:
            left = 1 - (now - piece.finished) / FLASH
            if left > 0:
                (x, y, side), grow = self._spot(piece), 2 * left
                self._square(snapshot, x - grow, y - grow, side + 2 * grow, side + 2 * grow, color("#ffffff", 0.75 * left))
        if self.pointed:
            x, y, side = self._spot(self.pointed)
            ring = Gsk.RoundedRect()
            ring.init_from_rect(Graphene.Rect().init(x - 1.5, y - 1.5, side + 3, side + 3), side * 0.3)
            snapshot.append_border(ring, [1.5] * 4, [text] * 4)

    def _heading(self, snapshot, group, text):
        quiet = text.copy()
        quiet.alpha *= 0.6
        title, note, count = (self.create_pango_layout(words) for words in (group.title, group.note, group.count()))
        bold, small = Pango.AttrList(), Pango.AttrList()
        bold.insert(Pango.attr_weight_new(Pango.Weight.BOLD))
        small.insert(Pango.attr_scale_new(0.82))
        small.insert(Pango.attr_font_features_new("tnum=1"))
        title.set_attributes(bold)
        note.set_attributes(small)
        count.set_attributes(small)
        base = group.top - HEADING + title.get_baseline() / Pango.SCALE
        for layout, x, fill in ((title, 0, text), (note, title.get_pixel_size()[0] + 8, quiet),
                                (count, self.get_width() - count.get_pixel_size()[0], quiet)):
            snapshot.save()
            snapshot.translate(Graphene.Point().init(x, base - layout.get_baseline() / Pango.SCALE))
            snapshot.append_layout(layout, fill)
            snapshot.restore()

    def _line(self, pieces, dark, empty):
        drawing = Gtk.Snapshot()
        for piece in pieces:
            self._resting(drawing, piece, dark, empty)
        return drawing.to_node()

    def _resting(self, snapshot, piece, dark, empty):
        fill = empty if piece.state != DONE else color(BUILT[dark] if piece.build else GREEN[dark][level(piece.size)])
        x, y, side = self._spot(piece)
        self._square(snapshot, x, y, side, side, fill)

    @staticmethod
    def _glass(snapshot, x, y, side, level, phase, fill):
        """A square with liquid up to `level` (0 to 1) and waves on top."""
        area, shape = Graphene.Rect().init(x, y, side, side), Gsk.RoundedRect()
        shape.init_from_rect(area, side * 0.22)
        glass, wall = fill.copy(), fill.copy()
        glass.alpha, wall.alpha = 0.15, 0.75
        snapshot.push_rounded_clip(shape)
        snapshot.append_color(glass, area)
        if level > 0:
            # The first drops and the last bit of room stay visible.
            top = y + side * (1 - min(0.94, max(0.12, level)))
            wave, steps = side * 0.05, 8
            path = Gsk.PathBuilder()
            path.move_to(x, y + side)
            for step in range(steps + 1):
                path.line_to(x + side * step / steps, top + wave * math.sin(phase + step / steps * 2 * math.pi))
            path.line_to(x + side, y + side)
            path.close()
            snapshot.append_fill(path.to_path(), Gsk.FillRule.WINDING, fill)
        snapshot.pop()
        snapshot.append_border(shape, [min(1, side * 0.1)] * 4, [wall] * 4)

    @staticmethod
    def _square(snapshot, x, y, width, height, fill):
        area = Graphene.Rect().init(x, y, width, height)
        shape = Gsk.RoundedRect()
        shape.init_from_rect(area, min(width, height) * 0.22)
        snapshot.push_rounded_clip(shape)
        snapshot.append_color(fill, area)
        snapshot.pop()

    def _animate(self):
        if not self.get_mapped() or not self.get_settings().props.gtk_enable_animations:
            self.queue_draw()
        elif not self.ticking:
            self.ticking = self.add_tick_callback(self._tick)

    def _tick(self, *_):
        now = time.monotonic()
        if now - self.drawn < 1 / FRAMES:
            return True
        self.drawn = now
        self.fresh = {piece: True for piece in self.fresh if now - piece.finished < FLASH}
        self.queue_draw()
        if self.active or self.fresh:
            return True
        self.ticking = 0
        return False


class Swatch(Gtk.Widget):
    def __init__(self, pick):
        super().__init__(width_request=12, height_request=12, valign=Gtk.Align.CENTER, accessible_role=Gtk.AccessibleRole.PRESENTATION)
        self.pick = pick

    def do_snapshot(self, snapshot):
        fill = self.pick(is_dark())
        if fill is None:
            fill = self.get_color()
            fill.alpha = 0.12
        Board._square(snapshot, 0, 0, 12, 12, fill)


def legend():
    box = Gtk.Box(spacing=5)

    def entry(text, *picks, after=""):
        if text:
            box.append(label(text, ["caption", "dim-label"], margin_start=8))
        for pick in picks:
            box.append(Swatch(pick))
        if after:
            box.append(label(after, ["caption", "dim-label"]))

    entry("Waiting", lambda _dark: None)
    entry("Now", lambda dark: color(ACTIVE[dark]))
    entry("Built", lambda dark: color(BUILT[dark]))
    entry("Downloaded", *(lambda dark, number=number: color(GREEN[dark][number]) for number in range(4)))
    return box
