import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from app_updates import cache, engine, github, sources


class CacheTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.addCleanup(mock.patch.stopall)
        mock.patch.dict("os.environ", XDG_STATE_HOME=folder.name).start()

    def test_only_for_the_same_key(self):
        cache.save("x", [1], ["a"], self.folder)
        self.assertEqual(cache.load("x", ["a"], self.folder)[0], [1])
        self.assertEqual(cache.load("x", ["b"], self.folder), (None, 0))
        self.assertEqual(cache.load("y", None, self.folder), (None, 0))

    def test_broken_files_count_as_none(self):
        cache.save("x", 1)
        for text in ("", "[]", "{}", "{\"key\": null", "3"):
            (engine.state_path() / "cache/x.json").write_text(text)
            self.assertEqual(cache.load("x"), (None, 0))

    def test_a_full_disk_is_no_error(self):
        (self.folder / "cache").write_text("a file in the way")
        cache.save("x", 1, folder=self.folder)

    def test_apps(self):
        """The versions are today's, what is new is from the last time."""
        apps = [app for app in sources.APPS if not app.hidden][:3]
        engine.remember([engine.Status(app, "1", "2", 5) for app in apps])
        # A check that fails for one app keeps its last answer.
        engine.remember([engine.Status(apps[0], "1", error="offline"), engine.Status(apps[1], "1", "3", 6)])
        with mock.patch.object(engine, "installed_versions", return_value={apps[0].id: "1", apps[1].id: "3", apps[2].id: "1"}), \
                mock.patch.object(sources, "register"):
            found, when = engine.remembered(self.folder)
        self.assertEqual([(status.app, status.latest, status.outdated) for status in found], [(apps[0], "2", True), (apps[1], "3", False)])
        self.assertGreater(when, 0)
        for data in ({apps[0].id: "x"}, [1], {apps[0].id: None}):
            cache.save("apps", data)
            with mock.patch.object(engine, "installed_versions", return_value={apps[0].id: "1"}), mock.patch.object(sources, "register"):
                self.assertEqual(engine.remembered(self.folder), ([], 0))

    def test_github(self):
        state = github.State([github.Commit("a", "b", "c")], "a", changes=[github.Change("x", "1", "2")])
        with mock.patch.object(github, "_head", return_value="head"), mock.patch.object(github, "_load", return_value=state):
            github.load(self.folder, "p")
            self.assertEqual(github.remembered(self.folder, "p")[0], state)
            self.assertEqual(github.remembered(self.folder, "other"), (None, 0))
            path = engine.state_path() / "cache/github.json"
            saved = json.loads(path.read_text())
            path.write_text(json.dumps({**saved, "data": {**saved["data"], "field of a newer version": 1}}))
            self.assertEqual(github.remembered(self.folder, "p"), (None, 0))
