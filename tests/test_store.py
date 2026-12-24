import io
import json
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock

from nixbox import ai, catalog, engine, install, permissions, sources, suggest
from nixbox.settings import Settings


def package(attribute, summary="", command="x"):
    return catalog.Package(attribute, attribute, "1", summary, "", True, command)


class CatalogTest(unittest.TestCase):
    LIST = {"version": 2, "packages": {
        "tool": {"pname": "tool", "version": "1.0", "meta": {"description": "Does {odd}  things", "homepage": ["https://a", "b"], "license": {"free": False}, "mainProgram": "tl"}},
        "python3Packages.tool": {"version": "1", "meta": {}}, "kdePackages.kate": {"version": "2", "meta": {"platforms": ["x86_64-linux"]}},
        "mac": {"version": "1", "meta": {"platforms": ["aarch64-darwin"]}}, "old": {"version": "1", "meta": {"insecure": True}}}}

    def test_list_is_read_in_pieces(self):
        text = json.dumps(self.LIST)
        for size in (1, 7, 100_000):
            entries = [catalog._entry(*one) for one in catalog._objects(text[at:at + size] for at in range(0, len(text), size))]
            self.assertEqual([entry for entry in entries if entry], [
                ["tool", "tool", "1.0", "Does {odd} things", "https://a", False, "tl"], ["kdePackages.kate", "kdePackages.kate", "2", "", "", True, ""]])
        with self.assertRaises(sources.SourceError):
            list(catalog._objects([text[:200]]))
        with self.assertRaises(sources.SourceError):
            list(catalog._objects(["<html>"]))

    def test_search(self):
        packages = [package("orca-c"), package("libvlc", command=""), package("vlc", "Media player"), package("mpv", "A media player for the terminal"), package("vlc-bin")]
        names = lambda text: [one.attribute for one in catalog.search(packages, text)]  # noqa: E731
        self.assertEqual(names("VLC"), ["vlc", "vlc-bin", "libvlc"])
        self.assertEqual(names("player media"), ["mpv", "vlc"])
        self.assertEqual(names("media-player"), ["mpv", "vlc"])
        self.assertEqual((names("orcac"), names(" "), names("nothing")), (["orca-c"], [], []))

    def test_without_network_the_last_list_does(self):
        with tempfile.TemporaryDirectory() as folder, mock.patch.dict("os.environ", XDG_STATE_HOME=folder), \
                mock.patch.object(sources, "_open", side_effect=OSError):
            with self.assertRaises(sources.SourceError):
                catalog.load()
            import gzip
            catalog._file().parent.mkdir(parents=True)
            catalog._file().write_bytes(gzip.compress(json.dumps([["a", "a", "1", "", "", True, ""]]).encode()))
            with mock.patch.object(catalog, "AGE", -1):
                self.assertEqual([one.attribute for one in catalog.load()], ["a"])


class InstallTest(unittest.TestCase):
    FACTS = {"name": "tool", "attribute": "tool", "version": "1", "summary": "Does things.", "homepage": "", "command": "tl", "path": ""}

    def settings(self, files, **facts):
        with tempfile.TemporaryDirectory() as folder:
            for name, text in files.items():
                file = Path(folder) / name
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_text(text)
            return install.settings_from(Path(folder), "tool", {**self.FACTS, **facts})

    def test_terminal_program(self):
        info = self.settings({"bin/other": "", "bin/tl": ""})
        self.assertEqual((info["kind"], info["command"], info["category"], info["summary"], info["type"]), ("cli", "tl", "Terminal", "Does things", "nixpkgs"))

    def test_window(self):
        entry = "[Desktop Entry]\nType=Application\nName=The Tool\nExec=env A=b /nix/store/x/bin/tl %U\nIcon=tool\nCategories=Qt;Network;Utility;\n[Desktop Action new]\nName=New\nExec=wrong\n"
        info = self.settings({"bin/tl": "", "bin/extra": "", "share/applications/tool.desktop": entry,
                              "share/applications/hidden.desktop": "[Desktop Entry]\nNoDisplay=true\nExec=extra\n"})
        self.assertEqual((info["name"], info["kind"], info["command"], info["icon"], info["category"]), ("The Tool", "gui", "tl", "tool", "Internet"))
        self.assertNotIn("desktopFile", info)
        info = self.settings({"bin/tl": "", "bin/extra": "", "share/applications/a.desktop": "[Desktop Entry]\nExec=extra\nName=Extra\n", "share/applications/b.desktop": entry})
        self.assertEqual((info["name"], info["desktopFile"]), ("The Tool", "b.desktop"))

    def test_a_library_is_refused(self):
        with self.assertRaisesRegex(engine.UpdateError, "no program"):
            self.settings({"lib/x.so": ""})

    def test_only_names_of_packages(self):
        for name in ("a b", "x;y", "../x", "", 'a"b'):
            self.assertIsNone(install.re.fullmatch(install.ATTRIBUTE, name), name)
        self.assertTrue(install.re.fullmatch(install.ATTRIBUTE, "kdePackages.kate"))


class PermissionsTest(unittest.TestCase):
    INFO = {"name": "Tool", "summary": "s", "kind": "gui", "command": "tool", "icon": "", "type": "nixpkgs", "configDir": "", "dataDirs": [],
            "presets": ["wayland", "secrets", "odd"], "folders": ["Downloads"]}

    def setUp(self):
        self.addCleanup(mock.patch.stopall)
        mock.patch.object(permissions, "SETTINGS", Settings(permissions={"secrets": "saved passwords"})).start()

    def test_change(self):
        self.assertEqual(permissions.changed(self.INFO, ["Webcam", "music"], ["downloads", "secrets", "usb"]),
                         {"presets": ["wayland", "odd", "webcam"], "folders": ["Music"]})
        with self.assertRaisesRegex(ValueError, "nonsense"):
            permissions.changed(self.INFO, ["nonsense"], [])
        self.assertEqual(self.INFO["folders"], ["Downloads"])

    def test_who_has_what(self):
        apps = [sources.added_app("tool", self.INFO), sources.added_app("cli", {**self.INFO, "name": "Cli", "kind": "cli", "presets": [], "folders": []}),
                sources.added_app("part", {**self.INFO, "install": False})]
        with mock.patch.object(sources, "APPS", apps):
            having, free = permissions.holders()
        self.assertEqual([(one.name, [app.id for app in found]) for one, found in having], [("secrets", ["tool"]), ("Downloads", ["tool"]), ("wayland", ["tool"]), ("odd", ["tool"])])
        self.assertEqual([app.id for app in free], ["cli"])

    def test_version_comes_with_the_system(self):
        from nixbox import cli
        app = sources.added_app("tool", self.INFO)
        with mock.patch.object(engine, "check", return_value=[engine.Status(app, "1.0")]), mock.patch.object(engine, "remember"), redirect_stdout(io.StringIO()) as out:
            cli.command_check(None)
        self.assertEqual((app.unpinned, app.attribute, out.getvalue()), (True, "tool", "Other\ntool  1.0  from nixpkgs\n"))

    def advise(self, *changes):
        app = sources.added_app("tool", self.INFO)
        return suggest.checked({"summary": " Fits  now. ", "changes": [{"permission": name, "allow": allow, "reason": "why"} for name, allow in changes]},
                               app, {kind: self.INFO[kind] for kind in ("presets", "folders")})

    def test_suggestions(self):
        advice = self.advise(("secrets", False), ("network", True), ("Downloads", False), ("Music", True), ("audio", False), ("nonsense", True), ("wayland", True))
        self.assertEqual(advice.access, {"presets": ["wayland", "odd", "network"], "folders": ["Music"]})
        self.assertEqual((set(advice.reasons), advice.summary), ({("presets", "secrets"), ("presets", "network"), ("folders", "Downloads"), ("folders", "Music")}, "Fits now."))

    def test_suggestions_keep_a_window_and_never_add_what_only_the_user_gives(self):
        self.assertEqual(self.advise(("wayland", False)).reasons, {})
        self.assertEqual(self.advise(("wayland", False), ("x11", True)).access["presets"], ["secrets", "odd", "x11"])
        app = sources.added_app("tool", {**self.INFO, "presets": ["wayland"]})
        answer = {"summary": "", "changes": [{"permission": "secrets", "allow": True, "reason": ""}]}
        self.assertEqual(suggest.checked(answer, app, {"presets": ["wayland"], "folders": []}).reasons, {})

    def test_the_assistant_only_reads(self):
        app = sources.added_app("tool", self.INFO)
        with tempfile.TemporaryDirectory() as folder:
            adviser = suggest.Adviser(app, {"presets": ["wayland"], "folders": []}, Path(folder), lambda *_a, **_k: None, None, assistant=ai.Choice("claude"))
            with mock.patch.object(adviser, "_think", return_value={"summary": "s", "changes": []}) as think:
                self.assertEqual(adviser.run().access, {"presets": ["wayland"], "folders": []})
            self.assertEqual(list(Path(folder).iterdir()), [])
        told = think.call_args.args[2]
        self.assertIn("allowed  wayland", told)
        self.assertIn("denied   secrets: Saved passwords (only the user)", told)


if __name__ == "__main__":
    unittest.main()
