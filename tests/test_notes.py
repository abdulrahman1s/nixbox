import tempfile
import unittest
from pathlib import Path
from unittest import mock

from app_updates import notes, sources
from app_updates.sources import Notes, find


class MarkdownTest(unittest.TestCase):
    def test_inline(self):
        cases = {
            "**Bold** & `a<b`": "<b>Bold</b> &amp; <tt>a&lt;b</tt>",
            "[`x`](https://a.b/c?d=1&e=2)": '<a href="https://a.b/c?d=1&amp;e=2"><tt>x</tt></a>',
            "by @me in https://github.com/a/b/pull/12": 'by @me in <a href="https://github.com/a/b/pull/12">#12</a>',
            "![pic](https://a.b/c.png)text <br> 1 < 2": "text  1 &lt; 2",
            "[bad](javascript:alert)": "bad",
            "2 * 3 * 4 and snake_case_name": "2 * 3 * 4 and snake_case_name",
        }
        for text, markup in cases.items():
            self.assertEqual(notes.inline(text), markup)

    def test_blocks(self):
        text = "## New\n<!-- hidden -->\n- one\n  more\n    - two\n\nA long\nline\n```\n<x>\n```\n---"
        self.assertEqual(notes.blocks(text), [
            ("heading", 2, "New"), ("item", 0, "one more"), ("item", 2, "two"),
            ("text", 0, "A long line"), ("code", 0, "&lt;x&gt;")])


class LoadTest(unittest.TestCase):
    def test_only_versions_in_between(self):
        self.assertEqual(sources.versions_between(["1.9", "1.10", "1.11", "1.12"], "1.9", "1.11"), ["1.11", "1.10"])

    def test_saved_notes_need_no_connection(self):
        app = find("codex")
        with tempfile.TemporaryDirectory() as folder:
            with (mock.patch.object(app, "releases_between", return_value=["1.2", "1.1"]),
                  mock.patch.object(app, "fetch_notes", side_effect=lambda v: Notes(v, "", "x") if v == "1.2" else None)):
                first = notes.load(app, "1.0", "1.2", Path(folder))
            with (mock.patch.object(app, "releases_between", side_effect=AssertionError),
                  mock.patch.object(app, "fetch_notes", side_effect=AssertionError)):
                self.assertEqual(notes.load(app, "1.0", "1.2", Path(folder)), first)
        self.assertEqual(first, ([Notes("1.2", "", "x")], 0))
