import unittest

from app_updates import highlight


class HighlightTest(unittest.TestCase):
    def kinds(self, text, language="code"):
        return [(text[start:end], kind) for start, end, kind in highlight.spans(text, language)]

    def test_nix(self):
        found = self.kinds("{ lib }: # note\nlet a-b = \"x ${lib.y} \\\" z\"; in { v.w = 12; s = ''\n  it's ''${no} ${yes}\n''; inherit a; }")
        for wanted in (("# note", "comment"), ("let", "keyword"), ("a-b", "property"), ('"x ${lib.y} \\" z"', "string"), ("${lib.y}", "inserted"),
                       ("in", "keyword"), ("v.w", "property"), ("12", "number"), ("''\n  it's ''${no} ${yes}\n''", "string"), ("${yes}", "inserted"),
                       ("inherit", "keyword")):
            self.assertIn(wanted, found)
        self.assertNotIn(("${no}", "inserted"), found)

    def test_json_and_unfinished_text(self):
        self.assertEqual(self.kinds('{"a": "b", "c": tru'), [('"a"', "property"), ('"b"', "string"), ('"c"', "property")])
        self.assertEqual(self.kinds("x = ''\n  half"), [("x", "property"), ("''\n  half", "string")])
        self.assertEqual(self.kinds("name: Tool\n  name: x"), [("name:", "field")])

    def test_diff(self):
        self.assertEqual(self.kinds("--- a/x\n+++ b/x\n@@ -1 @@\n-a\n+b\n c", "diff"),
                         [("--- a/x", "file"), ("+++ b/x", "file"), ("@@ -1 @@", "place"), ("-a", "removed"), ("+b", "added")])
        self.assertEqual([highlight.guess(text) for text in ("--- a/x\n+++ b/x", "{ lib }: x", "tool: 1 -> 2")], ["diff", "code", None])
