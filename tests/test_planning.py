import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from app_updates import download, planning


def line(**event):
    return "@nix " + json.dumps(event)


class PlanningTest(unittest.TestCase):
    def test_steps_add_up(self):
        self.assertAlmostEqual(sum(share for _step, _title, share in planning.STEPS), 1)
        values = [planning.overall(step, part) for step, _title, _share in planning.STEPS for part in (0, 0.5, 2)]
        self.assertEqual(values, sorted(values))

    def test_reader(self):
        seen = []
        reader = planning.Reader(lambda *report: seen.append(report), files=4, packages=2)
        # Source lookups during the evaluation are not the last step.
        reader.line(line(action="start", type=109, fields=["/nix/store/a", "https://x"], text="querying info about 'a'"))
        for number in range(6):
            reader.line(line(action="msg", level=4, msg=f"evaluating file '{number}'"))
        self.assertEqual([seen[0], seen[-1]], [(planning.READ, 0.25, "1 files read"), (planning.READ, 0.98, "6 files read")])
        reader.line(line(action="start", type=0, text="querying info about missing paths"))
        for cache in ("https://x", "https://y"):
            reader.line(line(action="start", type=109, fields=["/nix/store/a", cache], text="querying info"))
        self.assertEqual(seen[-1], (planning.ASK, 0.5, "1 packages checked"))
        reader.line(line(action="msg", level=0, msg="\x1b[31merror:\x1b[0m broken"))
        reader.line("plain")
        reader.line("@nix {")
        self.assertEqual(reader.text, ["error: broken", "plain"])

    def test_evaluate(self):
        def start(command, **_options):
            self.assertIn("--dry-run", command)
            return mock.Mock(stderr=io.StringIO(line(action="msg", level=0, msg="this derivation will be built:") + "\n"),
                             stdout=io.StringIO(json.dumps([{"drvPath": "/nix/store/x.drv"}])), wait=lambda: 0)

        with tempfile.TemporaryDirectory() as folder:
            self.assertEqual(planning.evaluate(folder, start, lambda *_: None, Path(folder)),
                             (0, "this derivation will be built:", "/nix/store/x.drv"))

    def test_inputs(self):
        github = {"type": "github", "owner": "o", "repo": "r", "rev": "1", "narHash": "sha256-a+b="}
        lock = {"root": "root", "nodes": {"root": {"inputs": {"a": "n", "b": "m", "c": ["a", "x"]}}, "n": {"locked": github},
                                          "m": {"locked": {"type": "git", "url": "file:///x"}}}}
        self.assertEqual(planning.inputs(lock), {"a": "github:o/r/1?narHash=sha256-a%2Bb%3D"})

    def test_sources(self):
        log = "\n".join((line(action="start", id=1, type=101, text="downloading"), line(action="result", id=1, type=105, fields=[5_000_000, 0, 0, 0]),
                         line(action="result", id=2, type=105, fields=[9, 0, 0, 0])))
        seen, process = [], mock.MagicMock()
        process.stderr = io.StringIO(log)
        with mock.patch.object(planning.subprocess, "Popen", return_value=process):
            planning.Sources(download.Control(), lambda *report: seen.append(report)).fetch({"nixpkgs": "github:x"})
        self.assertEqual(seen, [(planning.SOURCES, 0, "0 of 1 · 5.0 MB · nixpkgs"), (planning.SOURCES, 1, "1 of 1 · 5.0 MB")])

    def test_cancelled_sources(self):
        control = download.Control()
        control.stop()
        with mock.patch.object(planning.subprocess, "Popen") as run, self.assertRaises(download.Stopped):
            planning.Sources(control, lambda *_: None).fetch({"nixpkgs": "github:x"})
        run.assert_not_called()
