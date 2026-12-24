import json
import subprocess
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

from app_updates import cli, engine, sources
from app_updates.sources import LOCAL, SHARED, find


class EngineTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.repo = Path(folder.name)
        self.pins = {
            SHARED: {"codex": {"version": "1.0.0", "hash": "a"}, "claude": {"version": "2.0.0", "sha256": "b"}},
            LOCAL: {"happier": {"version": "0.1.0", "hash": "c"}},
        }
        for file, content in self.pins.items():
            (self.repo / file).parent.mkdir(exist_ok=True)
            (self.repo / file).write_text(json.dumps(content))
        self.events = []
        self.updater = engine.Updater(self.repo, lambda phase, **_: self.events.append(phase), lambda plan: True, state=self.repo)
        self.runtime = self.repo / "runtime"
        self.runtime.mkdir()
        self.addCleanup(mock.patch.stopall)
        mock.patch.dict("os.environ", XDG_RUNTIME_DIR=str(self.runtime)).start()
        mock.patch.object(engine, "short_of_space", return_value=False).start()
        for command in (["init", "-q"], ["add", "."], ["-c", "user.name=t", "-c", "user.email=t", "commit", "-qm", "t"]):
            subprocess.run(["git", *command], cwd=self.repo, check=True)
        mock.patch.object(engine.Updater, "_evaluate", return_value="/system").start()
        mock.patch.object(engine.Updater, "_download").start()
        for name in ("codex", "claude"):
            app = find(name)
            mock.patch.object(app, "latest", return_value="9.0.0").start()
            mock.patch.object(app, "resolve", return_value=sources.Release({"version": "9.0.0", "hash": "new"})).start()

    def read(self, file=SHARED):
        return json.loads((self.repo / file).read_text())

    def update(self, build, *names):
        with mock.patch.object(engine.Updater, "_build", build):
            return self.updater.update([find(name) for name in names])

    def test_checkout_is_untouched_until_installed(self):
        seen = []

        def build(_updater, tree, _link):
            seen.append(json.loads((tree / SHARED).read_text())["codex"]["version"])
            return False, "error: something else"

        with self.assertRaises(engine.UpdateError):
            self.update(build, "codex")
        self.assertEqual((seen, self.read()), (["9.0.0"], self.pins[SHARED]))
        self.assertEqual(list(self.runtime.iterdir()), [])

    def test_one_broken_app_does_not_hold_back_the_other(self):
        log = "error: Cannot build '/nix/store/" + "a" * 32 + "-codex-9.0.0.drv'."
        seen = []

        def build(_updater, tree, _link):
            seen.append({app: pin["version"] for app, pin in json.loads((tree / SHARED).read_text()).items()})
            if len(seen) == 2:
                raise engine.Cancelled
            return False, log

        with self.assertRaises(engine.Cancelled):
            self.update(build, "codex", "claude")
        self.assertEqual(seen, [{"codex": "9.0.0", "claude": "9.0.0"}, {"codex": "1.0.0", "claude": "9.0.0"}])
        self.assertEqual(self.read(), self.pins[SHARED])

    def test_installed_update_keeps_edits_made_meanwhile(self):
        def build(_updater, _tree, link):
            content = self.read()
            content["claude"]["version"] = "3.0.0"
            (self.repo / SHARED).write_text(json.dumps(content))
            link.symlink_to(engine.PROFILE.resolve())
            return True, ""

        profile = self.repo / "profile"
        profile.mkdir()
        with (mock.patch.object(engine, "PROFILE", profile), mock.patch.object(engine.Updater, "_diff", return_value=""),
              mock.patch.object(engine.Updater, "_install", return_value=True)):
            self.update(build, "codex")
        self.assertEqual({app: pin["version"] for app, pin in self.read().items()}, {"codex": "9.0.0", "claude": "3.0.0"})

    def test_copy_matches_what_nix_sees(self):
        (self.repo / LOCAL).unlink()  # deleted, not committed
        (self.repo / "new.nix").write_text("staged")
        subprocess.run(["git", "add", "new.nix"], cwd=self.repo, check=True)
        (self.repo / "new.nix").write_text("edited")
        (self.repo / "untracked").write_text("x")
        (self.repo / "link").symlink_to("new.nix")
        subprocess.run(["git", "add", "link"], cwd=self.repo, check=True)
        before = self.updater._fingerprint()
        copy = self.updater._stage(self.repo / "runtime/copy")
        self.assertEqual((copy / "new.nix").read_text(), "edited")
        self.assertTrue((copy / "link").is_symlink())
        self.assertFalse((copy / "untracked").exists() or (copy / LOCAL).exists())
        self.assertEqual(engine.Updater(copy, None, None, state=copy)._fingerprint(), before)
        (self.repo / "new.nix").write_text("again")
        self.assertNotEqual(self.updater._fingerprint(), before)

    def downloads(self):
        """Replace the downloads: each runs until its event is set."""
        gates, running, most = {}, [], [0]

        def fetch(_updater, app, _release, control):
            running.append(app.id)
            most[0] = max(most[0], len(running))
            try:
                while not gates.setdefault(app.id, threading.Event()).wait(0.01):
                    control.check()
                    if control.paused:
                        control.leave()
                        running.remove(app.id)
                        control.running.wait()
                        control.enter()
                        running.append(app.id)
            finally:
                running.remove(app.id)

        mock.patch.object(engine.Updater, "_download", fetch).start()
        return gates, running, most

    def begin(self, *names):
        """Run an update of made-up apps on a thread; its result ends up in a list."""
        pins = {name: {"version": "1", "hash": "x"} for name in "abcde"}
        apps = {name: mock.Mock(id=name, pname=name, file=LOCAL, latest=lambda: "2",
                                resolve=lambda version: sources.Release({"version": version, "hash": "y"})) for name in pins}
        for name, app in apps.items():
            app.name = name.upper()
        (self.repo / LOCAL).write_text(json.dumps(pins))
        mock.patch.object(engine, "write_pins", lambda _tree, wanted: self.written.append(
            sorted(app.id for app, pin in wanted.items() if pin["version"] == "2"))).start()
        self.written, result = [], []

        def work():
            try:
                result.append(self.updater.update([apps[name] for name in names]))
            except Exception as error:
                result.append(error)

        thread = threading.Thread(target=work)
        thread.start()
        return apps, thread, result

    def until(self, condition):
        end = time.monotonic() + 5
        while not condition():
            self.assertLess(time.monotonic(), end, "nothing happened")
            time.sleep(0.005)

    def test_three_downloads_at_a_time(self):
        gates, running, most = self.downloads()
        with mock.patch.object(engine.Updater, "_build", side_effect=engine.Cancelled):
            apps, thread, _result = self.begin("a", "b", "c", "d")
            self.until(lambda: len(running) == 3)
            self.assertEqual(sorted(running), ["a", "b", "c"])
            self.assertTrue(self.updater.add(apps["e"]))  # joins while the others download
            self.assertFalse(self.updater.add(apps["a"]))
            # A paused download makes room, and waits for its turn afterwards.
            self.updater.jobs[apps["a"]].control.pause()
            self.until(lambda: sorted(running) == ["b", "c", "d"])
            self.updater.jobs[apps["a"]].control.resume()
            for name in "bcdea":
                gates.setdefault(name, threading.Event()).set()
            thread.join(5)
        self.assertEqual((most[0], self.written), (3, [["a", "b", "c", "d", "e"]]))
        self.assertFalse(self.updater.add(apps["a"]))

    def test_one_download_can_fail_or_be_cancelled(self):
        gates, running, _most = self.downloads()
        with mock.patch.object(engine.Updater, "_build", side_effect=engine.Cancelled):
            apps, thread, _result = self.begin("a", "b")
            self.until(lambda: len(running) == 2)
            apps["c"].latest = mock.Mock(side_effect=sources.SourceError("no answer"))
            self.updater.add(apps["c"])
            self.until(lambda: self.updater.jobs[apps["c"]].state == "failed")
            self.assertEqual(self.updater.jobs[apps["c"]].error, "C: no answer")
            self.assertTrue(self.updater.cancel_app(apps["a"]))
            self.until(lambda: self.updater.jobs[apps["a"]].state == "cancelled")
            gates.setdefault("b", threading.Event()).set()
            thread.join(5)
        self.assertEqual(self.written, [["b"]])

    def test_cancel_one_during_the_build(self):
        gates, _running, _most = self.downloads()
        gates.update({name: threading.Event() for name in "ab"})
        for gate in gates.values():
            gate.set()
        builds = []

        def build(updater, _tree, _link):
            builds.append(1)
            if len(builds) == 1:
                self.assertTrue(updater.cancel_app(next(app for app in updater.jobs if app.id == "a")))
                return False, "terminated"
            raise engine.Cancelled

        with mock.patch.object(engine.Updater, "_build", build):
            _apps, thread, _result = self.begin("a", "b")
            thread.join(5)
        self.assertEqual(self.written, [["a", "b"], ["b"]])

    def test_everything_cancelled_or_failed(self):
        _gates, running, _most = self.downloads()
        apps, thread, result = self.begin("a", "b")
        self.until(lambda: len(running) == 2)
        self.updater.cancel()
        thread.join(5)
        self.assertIsInstance(result[0], engine.Cancelled)
        self.assertEqual((running, list(self.runtime.iterdir())), ([], []))

    def test_second_update_is_refused(self):
        self.updater._lock()
        with self.assertRaisesRegex(engine.UpdateError, "already running"):
            self.updater.update([find("codex")])

    def test_cancel_before_start(self):
        self.updater.cancel()
        with self.assertRaises(engine.Cancelled):
            self.updater._run(["true"])

    def test_installed_versions_prefer_the_system(self):
        file = self.repo / engine.INSTALLED
        file.parent.mkdir(parents=True)
        file.write_text('{"codex": "0.9.0"}')
        versions = engine.installed_versions(self.repo, self.repo)
        self.assertEqual((versions["codex"], versions["happier"]), ("0.9.0", "0.1.0"))

    def test_other_changes(self):
        diff = ("Version changes:\n[U.]  #1  claude-code  2.1.1 -> 2.1.2\n[U*]  #2  mesa  26.1 -> 26.2\n"
                "[C.]  #3  photocraft-sandboxed  <none> x2 -> <none>\nRemoved packages:\n[R.]  #1  chatgpt  26.1\n"
                "[R.]  #2  unit-x.mount  <none>\nClosure size: 1 -> 2")
        self.assertEqual(engine.other_changes(diff, [find("claude"), find("photocraft")]),
                         ["mesa: 26.1 -> 26.2", "chatgpt: removed"])


class SourcesTest(unittest.TestCase):
    def test_versions(self):
        self.assertTrue(sources.is_newer("1.100.2", "1.99.9"))
        self.assertFalse(sources.is_newer("0.1.4", "0.9.1"))
        self.assertFalse(sources.is_newer("1.0", "1.0"))

    def test_tags(self):
        self.assertEqual(find("happier")._version("cli-v0.2.28"), "0.2.28")
        self.assertIsNone(find("happier")._version("cli-v0.2.28-dev.12"))
        self.assertIsNone(find("sklauncher")._version("v5.0.1"))

    def test_checksum_is_required(self):
        with self.assertRaises(sources.SourceError):
            sources.sri(None)

    def test_names(self):
        self.assertIs(find("Brave"), find("brave-origin"))
        self.assertIsNone(find("blender"))


class CliTest(unittest.TestCase):
    def test_limit(self):
        self.assertEqual([cli.parse_limit(text) for text in ("0", "500k", "1.5M", "2MB/s")], [0, 500_000, 1_500_000, 2_000_000])

    def test_download_line(self):
        details = {"state": "downloading", "done": 25_000_000, "total": 100_000_000, "speed": 2_500_000, "wait": 0}
        self.assertEqual(cli.describe_download(details), "25.0 MB of 100 MB · 2.5 MB/s · 30 s left")
