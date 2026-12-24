"""Colours for Nix, JSON and diffs in a text view.

A few patterns rather than a parser: the text is often still being written, so
an open string or comment simply reaches to the end.
"""

import re

CODE = re.compile(r"""
    (?P<field>^(?:possible|reason|name|summary|kind|command|icon|presets|folders|configDir|dataDirs|note|package|edits|file|find|replace):(?=[ ]|$))
  | (?P<comment>\#[^\n]*|/\*.*?(?:\*/|\Z))
  | (?P<property>"(?:\\.|[^"\\\n])*"(?=\s*:)|(?<![\w.'-])[A-Za-z_][\w.'-]*(?=\s*=(?!=)))
  | (?P<string>''(?:'''|''[$\\]|'(?!')|[^'])*(?:''|\Z)|"(?:\\.|[^"\\])*(?:"|\Z))
  | (?P<keyword>(?<![\w.'-])(?:let|in|with|rec|inherit|if|then|else|assert|or|true|false|null)(?![\w'-]))
  | (?P<number>(?<![\w.'-])\d+(?:\.\d+)*(?![\w.'-]))
""", re.X | re.S | re.M)
INSERTED = re.compile(r"(?<!')\$\{[^}\n]*\}?")
DIFF = re.compile(r"(?P<file>^(?:---|\+\+\+) .*$)|(?P<place>^@@.*$)|(?P<added>^\+.*$)|(?P<removed>^-.*$)", re.M)
ERROR = re.compile(r"(?P<removed>^.*\berror\b.*$)", re.M | re.I)

COLORS = {  # kind: (dark, light)
    "comment": ("#9a9996", "#77767b"), "string": ("#8ff0a4", "#1b7f4c"), "inserted": ("#f9c56b", "#9c4f00"),
    "keyword": ("#dc8add", "#813d9c"), "number": ("#ffa348", "#b84100"), "property": ("#99c1f1", "#1a5fb4"),
    "field": ("#62a0ea", "#1c71d8"), "file": ("#9a9996", "#77767b"), "place": ("#dc8add", "#813d9c"),
    "added": ("#8ff0a4", "#1b7f4c"), "removed": ("#ff8f87", "#c01c28"),
}


def spans(text, language="code"):
    """[(start, end, kind)]; a later one lies on top of an earlier one."""
    found = []
    for match in {"code": CODE, "diff": DIFF, "error": ERROR}[language].finditer(text):
        found.append((*match.span(), match.lastgroup))
        if match.lastgroup == "string":
            found += [(match.start() + part.start(), match.start() + part.end(), "inserted") for part in INSERTED.finditer(match[0])]
    return found


def guess(text):
    """The language of a text for people, or None when it is plain."""
    if re.search(r"^(--- a/|@@ )", text, re.M):
        return "diff"
    return "code" if re.match(r"\s*(\{|#)", text) else None


class Painter:
    """Colours parts of one Gtk.TextBuffer."""

    def __init__(self, buffer, dark):
        self.buffer = buffer
        self.tags = {kind: buffer.create_tag(None, foreground=colors[0 if dark else 1], weight=700 if kind == "field" else 400)
                     for kind, colors in COLORS.items()}

    def paint(self, start, text, language="code"):
        """`text` is what the buffer holds from the character `start` on."""
        at, end = self.buffer.get_iter_at_offset, self.buffer.get_iter_at_offset(start + len(text))
        for tag in self.tags.values():
            self.buffer.remove_tag(tag, at(start), end)
        for begin, stop, kind in spans(text, language):
            self.buffer.apply_tag(self.tags[kind], at(start + begin), at(start + stop))
