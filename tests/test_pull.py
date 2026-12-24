import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from app_updates import engine, pin, sources, system

PINS = "app-updates/versions.json"


def git(folder, *command):
    return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t", *command], cwd=folder, check=True, capture_output=True, text=True).stdout.strip()


class PullTest(unittest.TestCase):
    """A checkout with edits of its own follows the branch on GitHub."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.theirs, self.mine = Path(folder.name) / "theirs", Path(folder.name) / "mine"
        self.theirs.mkdir()
        git(self.theirs, "init", "-q", "-b", "main")
        self.write(self.theirs, {"a.nix": "1\n2\n3\n4\n5\n6\n7\n", "flake.lock": '{"nodes": {"root": {"inputs": {}}}}\n', PINS: self.pins(x="1", y="1", z="1")})
        git(self.theirs, "add", ".")
        git(self.theirs, "commit", "-qm", "one")
        git(folder.name, "clone", "-q", str(self.theirs), str(self.mine))

    @staticmethod
    def pins(**versions):
        return json.dumps({name: {"version": version} for name, version in versions.items()}) + "\n"

    @staticmethod
    def write(root, files):
        for name, text in files.items():
            (root / name).parent.mkdir(exist_ok=True)
            (root / name).write_text(text)

    def publish(self, **files):
        self.write(self.theirs, {"a.nix": "1\n2\n3\n4\n5\n6\nseven\n", PINS: self.pins(x="2", y="3", z="1"), **files})
        git(self.theirs, "add", ".")
        git(self.theirs, "commit", "-qm", "two")
        return git(self.theirs, "rev-parse", "HEAD")

    def pull(self, rev, lock="", branch="main"):
        return subprocess.run(["zsh", "-f", str(system.PULL), str(self.theirs), branch, PINS, str(self.mine), lock, rev], capture_output=True, text=True)

    def test_edits_are_merged(self):
        rev = self.publish()
        self.write(self.mine, {"a.nix": "one\n2\n3\n4\n5\n6\n7\n", PINS: self.pins(x="1.5", y="4", z="2")})
        done = self.pull(rev)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual((git(self.mine, "rev-parse", "HEAD"), (self.mine / "a.nix").read_text()), (rev, "one\n2\n3\n4\n5\n6\nseven\n"))
        self.assertEqual({name: entry["version"] for name, entry in json.loads((self.mine / PINS).read_text()).items()}, {"x": "2", "y": "4", "z": "2"})
        self.assertEqual(self.pull(rev).returncode, 0)  # already there

    def test_a_versions_file_that_is_not_on_github_yet(self):
        rev = self.publish()
        self.addCleanup(mock.patch.stopall)
        mock.patch(f"{__name__}.PINS", "versions.json").start()
        self.write(self.mine, {PINS: self.pins(x="1")})
        for staged in (False, True):
            if staged:
                git(self.mine, "reset", "-q", "--hard", "HEAD~1")
                self.write(self.mine, {PINS: self.pins(x="1")})
                git(self.mine, "add", PINS)
            done = self.pull(rev)
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertEqual((git(self.mine, "rev-parse", "HEAD"), json.loads((self.mine / PINS).read_text())), (rev, {"x": {"version": "1"}}))

    def test_a_conflict_changes_nothing(self):
        rev, before = self.publish(), git(self.mine, "rev-parse", "HEAD")
        self.write(self.mine, {"a.nix": "1\n2\n3\n4\n5\n6\nmine\n"})
        done = self.pull(rev)
        self.assertEqual((done.returncode, git(self.mine, "rev-parse", "HEAD"), (self.mine / "a.nix").read_text()), (1, before, "1\n2\n3\n4\n5\n6\nmine\n"))
        self.assertIn("a.nix", done.stderr)

    def test_refusals(self):
        rev = self.publish()
        self.assertIn("not a commit", self.pull("main").stderr)
        self.assertIn("not trunk", self.pull(rev, branch="trunk").stderr)
        git(self.mine, "commit", "-q", "--allow-empty", "-m", "mine")
        self.assertIn("not on GitHub", self.pull(rev).stderr)


class PinTest(unittest.TestCase):
    def test_only_newer_ones_change(self):
        with tempfile.TemporaryDirectory() as folder:
            file = Path(folder) / "versions.json"
            file.write_text(json.dumps({"a": {"version": "1"}, "b": {"version": "2"}, "other": {"version": "5"}}))
            apps = [mock.Mock(id=id, latest=lambda: "2", resolve=lambda version: sources.Release({"version": version, "hash": "h"})) for id in "abc"]
            pin.refresh(apps, file, lambda line: None)
            self.assertEqual(json.loads(file.read_text()), {
                "a": {"version": "2", "hash": "h"}, "b": {"version": "2"}, "other": {"version": "5"}, "c": {"version": "2", "hash": "h"}})

    def test_a_wrong_definition_is_named(self):
        with self.assertRaisesRegex(sources.SourceError, "tool"):
            sources.define({"id": "tool", "name": "Tool", "summary": "", "speed": 1})
        self.assertEqual(sources.define({"id": "tool", "name": "Tool", "summary": "", "pins": "local"}).file, sources.LOCAL)


class SingleFileTest(unittest.TestCase):
    def test_one_versions_file_is_enough(self):
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(engine, "PIN_FILES", ("v.json",)):
            (Path(folder) / "v.json").write_text('{"a": {"version": "1"}, "b": {"version": "1"}}')
            engine.write_pins(Path(folder), {mock.Mock(id="a", file="v.json"): {"version": "2"}})
            self.assertEqual({name: entry["version"] for name, entry in engine.read_pins(Path(folder)).items()}, {"a": "2", "b": "1"})
