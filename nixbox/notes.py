"""Release notes: fetching them, and Markdown to Pango markup."""

import json
import re
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict
from html import escape, unescape

from .sources import Notes

# Newest releases shown; the rest is a click away on the web. Each costs one
# of the 60 requests GitHub allows per hour.
MAX_RELEASES = 8


def load(app, installed, latest, folder):
    """(notes newest first, number of older releases left out). Fetched notes
    are kept, so they open again without a connection."""
    cache = folder / "notes" / app.id
    index = cache / f"{installed}..{latest}.json"
    try:
        versions = json.loads(index.read_text())
    except (OSError, ValueError):
        versions = app.releases_between(installed, latest)
        _store(index, versions)

    def one(version):
        file = cache / f"{version}.json"
        try:
            saved = json.loads(file.read_text())
            return Notes(**saved) if saved else None
        except (OSError, ValueError, TypeError):
            found = app.fetch_notes(version)
            _store(file, asdict(found) if found else None)
            return found

    with ThreadPoolExecutor(max_workers=4) as pool:
        found = list(pool.map(one, versions[:MAX_RELEASES]))
    return [notes for notes in found if notes], max(0, len(versions) - MAX_RELEASES)


def _store(file, content):
    try:
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(json.dumps(content))
    except OSError:
        pass  # only a cache


def _link(url, text):
    return f'<a href="{escape(url)}">{text}</a>'


def inline(text):
    """One line of Markdown as Pango markup."""
    kept = []

    def keep(markup):
        kept.append(markup)
        return f"\0{len(kept) - 1}\0"

    text = text.replace("\0", "")
    text = re.sub(r"`+([^`]+)`+", lambda m: keep(f"<tt>{escape(m[1])}</tt>"), text)
    text = re.sub(r"!\[[^\]]*\]\([^)]*\)", "", text)
    text = unescape(re.sub(r"</?[A-Za-z][^>]*>", "", text))
    text = re.sub(r"\[([^\]]+)\]\((https?://[^\s)]+)[^)]*\)", lambda m: keep(_link(m[2], escape(m[1]))), text)
    text = re.sub(r"\[([^\]]+)\]\([^)]*\)", r"\1", text)
    text = re.sub(r"https?://github\.com/[\w.-]+/[\w.-]+/(?:pull|issues)/(\d+)", lambda m: keep(_link(m[0], f"#{m[1]}")), text)
    text = re.sub(r"https?://[^\s<>)\0]+", lambda m: keep(_link(m[0], escape(m[0]))), text)
    text = escape(text, quote=False)
    text = re.sub(r"\*\*(\S(?:.*?\S)?)\*\*|__(\S(?:.*?\S)?)__", lambda m: f"<b>{m[1] or m[2]}</b>", text)
    text = re.sub(r"(?<![\w*])\*(\S(?:[^*]*\S)?)\*(?![\w*])", r"<i>\1</i>", text)
    # Kept parts can hold others: a link whose text is code.
    while "\0" in text:
        text = re.sub(r"\0(\d+)\0", lambda m: kept[int(m[1])], text)
    return text.strip()


def blocks(markdown):
    """[(kind, level, markup)], kind being heading, item, text or code."""
    result, paragraph, code = [], [], None

    def flush():
        if paragraph:
            markup = inline(" ".join(paragraph))
            if markup:
                result.append(("text", 0, markup))
            paragraph.clear()

    for line in re.sub(r"<!--.*?-->", "", markdown, flags=re.S).split("\n"):
        if re.match(r"\s*(```|~~~)", line):
            flush()
            if code is None:
                code = []
            else:
                result.append(("code", 0, escape("\n".join(code))))
                code = None
        elif code is not None:
            code.append(line)
        elif heading := re.match(r"(#{1,6})\s+(.*?)\s*#*$", line):
            flush()
            if markup := inline(heading[2]):
                result.append(("heading", len(heading[1]), markup))
        elif item := re.match(r"(\s*)(?:[-*+]|\d+[.)])\s+(.*)", line):
            flush()
            result.append(("item", min(3, len(item[1].expandtabs(4)) // 2), item[2]))
        elif not line.strip() or re.fullmatch(r"\s*([-*_])(\s*\1){2,}\s*", line):
            flush()
        elif line[0].isspace() and result and result[-1][0] == "item" and not paragraph:
            kind, level, text = result[-1]
            result[-1] = (kind, level, f"{text} {line.strip()}")
        else:
            paragraph.append(line.strip().removeprefix("> "))
    flush()
    if code:
        result.append(("code", 0, escape("\n".join(code))))
    # Items collect their following lines first, so they are formatted last.
    return [(kind, level, inline(text) if kind == "item" else text) for kind, level, text in result]
