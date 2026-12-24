import json
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

from app_updates import cleanup, engine, nixcache, sources, system
from app_updates.engine import Cancelled

DRY_RUN = """evaluation warning: x
these 2 derivations will be built:
  /nix/store/%s-a.drv
  /nix/store/%s-b.drv
these 2 paths will be fetched (1.5 MiB download, 2.0 GiB unpacked):
  /nix/store/%s-tmux-3.8
  /nix/store/%s-tmux-3.8-man
""" % tuple(letter * 32 for letter in "abcd")


class NixCacheTest(unittest.TestCase):
    def test_dry_run(self):
        found = nixcache.parse_dry_run(DRY_RUN)
        self.assertEqual((found.builds, len(found.paths), found.download, found.unpacked), (2, 2, 1572864, 2 * 1024**3))
        self.assertEqual(nixcache.parse_dry_run("this derivation will be built:\n  /nix/store/x.drv").builds, 1)
        self.assertEqual(nixcache.parse_dry_run("").paths, [])

    def test_hash(self):
        self.assertEqual(nixcache.sri_from_nix("sha256:0vga7g1rnp0pqpfalwgq8qba10nq3zbbavwmy94gm5crimb6gy2c"),
                         "sha256-TPhnVo2ZlfpI8pVvtdYf2IKgFkb4carcxRdcm8M76m0=")


class AskerTest(unittest.TestCase):
    def test_a_closed_connection_is_opened_again(self):
        """Kept connections are reused; one the server dropped is replaced."""
        made = []

        def connect(*_args, **_options):
            answer = mock.Mock(status=200, read=lambda: b"text")
            made.append(mock.Mock(getresponse=mock.Mock(side_effect=[answer, answer, ConnectionResetError()] if not made else lambda: answer)))
            return made[-1]

        with mock.patch.object(nixcache.http.client, "HTTPSConnection", connect), mock.patch.object(nixcache.urllib.request, "getproxies", return_value={}):
            asker = nixcache.Asker()
            self.assertEqual([asker.get("https://a.b/x.narinfo", {}) for _ in range(4)], [b"text"] * 4)
        self.assertEqual(len(made), 2)

    def test_missing(self):
        gone = mock.Mock(getresponse=lambda: mock.Mock(status=404, reason="", headers={}, read=lambda: b""))
        with mock.patch.object(nixcache.http.client, "HTTPSConnection", return_value=gone), mock.patch.object(nixcache.urllib.request, "getproxies", return_value={}):
            self.assertIsNone(nixcache.describe("/nix/store/" + "a" * 32 + "-x", [("https://a.b", {})], nixcache.Asker()))


class SystemTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.events = []
        self.updater = system.SystemUpdater(
            self.root, lambda phase, **_: self.events.append(phase), lambda plan: False, agree=lambda fetch: True, state=self.root)
        self.addCleanup(mock.patch.stopall)
        mock.patch.dict("os.environ", XDG_RUNTIME_DIR=str(self.root)).start()
        mock.patch.object(system.github, "repo_name", return_value="me/conf").start()
        profile = self.root / "profile"
        (profile / "kernel-modules").mkdir(parents=True)
        (self.root / "new/kernel-modules").mkdir(parents=True)
        mock.patch.object(system, "PROFILE", profile).start()
        for name in ("_require_space", "_fetch"):
            mock.patch.object(self.updater, name).start()
        self.stage = mock.patch.object(self.updater, "_stage", side_effect=lambda target: target).start()
        self.pull = mock.patch.object(self.updater, "_pull").start()
        self.install = mock.patch.object(self.updater, "_install", return_value=True).start()
        mock.patch.object(self.updater, "_diff", return_value="").start()
        mock.patch.object(self.updater, "_build", side_effect=self.build).start()

    def build(self, _tree, link, *_):
        link.unlink(missing_ok=True)
        link.symlink_to(self.root / "new")
        return True, ""

    def test_declined_update_leaves_the_checkout_alone(self):
        with mock.patch.object(self.updater, "_fingerprint", return_value="1"), self.assertRaises(Cancelled):
            self.updater.upgrade()
        self.assertEqual([call.args[0].name for call in self.pull.call_args_list], ["checkout"])
        self.install.assert_not_called()

    def test_checkout_follows_only_after_installing(self):
        order = []
        self.pull.side_effect = lambda repo, lock=None: order.append(repo.name)
        self.install.side_effect = lambda *_: order.append("install") or True
        self.updater.confirm = lambda plan: True
        with mock.patch.object(self.updater, "_fingerprint", return_value="1"):
            self.updater.upgrade()
        self.assertEqual(order, ["checkout", "install", self.root.name])

    def test_the_chosen_commit_is_pulled(self):
        updater = system.SystemUpdater(self.root, lambda *_, **__: None, None, agree=None, rev="a" * 40)
        for file in (sources.SHARED, sources.LOCAL):
            (self.root / file).parent.mkdir(parents=True, exist_ok=True)
            (self.root / file).write_text("{}")
        with mock.patch.object(system.subprocess, "run", return_value=mock.Mock(returncode=0, stdout="", stderr="")) as run:
            updater._pull(self.root)
        self.assertEqual(run.call_args.args[0][-3:], [str(self.root), "", "a" * 40])

    def test_apps_with_their_own_update_stay(self):
        """Hidden ones, and those whose package needs a new pin, go along."""
        for file, text in {sources.SHARED: {"claude": {"version": "1", "sha256": "a"}, "codex": {"version": "1", "hash": "a"}, "chatgpt": {"version": "1", "hash": "a"}},
                           sources.LOCAL: {}}.items():
            (self.root / file).parent.mkdir(parents=True, exist_ok=True)
            (self.root / file).write_text(json.dumps(text))
        updater = system.SystemUpdater(self.root, lambda *_, **__: None, None, agree=None, rev="a" * 40)

        def pull(*_args, **_options):
            (self.root / sources.SHARED).write_text(json.dumps({"claude": {"version": "2", "sha256": "b"}, "codex": {"version": "2", "hash": "b", "more": "c"},
                                                                "chatgpt": {"version": "2", "hash": "b"}, "new": {"version": "1"}}))
            return mock.Mock(returncode=0, stdout="", stderr="")

        with mock.patch.object(system.subprocess, "run", pull):
            updater._pull(self.root)
        self.assertEqual({name: pin["version"] for name, pin in engine.read_pins(self.root).items()}, {"claude": "1", "codex": "2", "chatgpt": "2", "new": "1"})

    def test_edits_made_during_the_build_are_built_too(self):
        with mock.patch.object(self.updater, "_fingerprint", side_effect=["1", "2", "2", "2"]), self.assertRaises(Cancelled):
            self.updater.upgrade()
        self.assertEqual(self.stage.call_count, 2)

    def test_pause_during_the_build(self):
        """The build stops, waits, and runs again; a real failure still ends it."""
        mock.patch.stopall()
        runs, updater = [], system.SystemUpdater(self.root, lambda phase, **_: self.events.append(phase), None, agree=None, state=self.root)

        def build(_self, *_):
            runs.append(1)
            if len(runs) == 1:
                updater.process = mock.Mock(poll=lambda: None)
                updater.pause()
                updater.process.terminate.assert_called_once()
                threading.Timer(0.05, updater.control.resume).start()
                return False, "terminated"
            return False, "broken"

        with mock.patch.object(engine.Updater, "_build", build):
            self.assertEqual(updater._build(), (False, "broken"))
        self.assertEqual((len(runs), self.events), (2, ["paused", "building"]))

    def test_new_core_limit_during_the_build(self):
        """The build starts again with it, but a long package is finished first."""
        mock.patch.stopall()
        runs, updater = [], system.SystemUpdater(self.root, lambda phase, **_: self.events.append(phase), None, agree=None, state=self.root)
        drv = "/nix/store/" + "a" * 32 + "-linux-7.4.drv"
        line = updater._build_progress()

        def event(**values):
            line("@nix " + json.dumps(values))

        def build(_self, *_):
            runs.append(updater.control.cores)
            updater.build_cores, updater.process = updater.control.cores, mock.Mock(poll=lambda: None)
            stop = updater.process.terminate
            if len(runs) == 1:
                self.assertIsNone(updater.apply_cores())
                updater.control.cores = 4
                self.assertIs(updater.apply_cores(), True)
                stop.assert_called_once()
                return False, "terminated"
            event(action="start", id=1, type=104)
            event(action="start", id=2, type=105, fields=[drv])
            if len(runs) == 2:
                updater.at_work[drv] -= 600
                updater.control.cores = 8
                name, seconds = updater.apply_cores()
                self.assertEqual((name, round(seconds)), ("linux-7.4", 600))
                event(action="result", id=1, type=105, fields=[0, 5, 1, 0])
                stop.assert_not_called()
                event(action="stop", id=2)
                event(action="result", id=1, type=105, fields=[1, 5, 0, 0])
                stop.assert_called_once()
                return False, "terminated"
            updater.at_work[drv] -= 600
            updater.control.cores = 2
            updater.apply_cores()
            updater.control.cores = 8  # changed back
            self.assertIsNone(updater.apply_cores())
            event(action="result", id=1, type=105, fields=[2, 5, 0, 0])
            stop.assert_not_called()
            return True, ""

        with mock.patch.object(engine.Updater, "_build", build):
            self.assertEqual(updater._build(), (True, ""))
        self.assertEqual(runs, [0, 4, 8])
        self.assertNotIn("paused", self.events)

    def test_the_evaluated_system_is_built(self):
        self.assertEqual(self.updater._target(), (engine.SYSTEM_ATTR,))
        self.updater.derivation = str(self.root / "gone.drv")
        self.assertEqual(self.updater._target(), (engine.SYSTEM_ATTR,))
        (self.root / "x.drv").touch()
        self.updater.derivation = str(self.root / "x.drv")
        self.assertEqual(self.updater._target(), (f"{self.root}/x.drv^out",))

    def test_build_progress(self):
        seen = []
        self.updater.emit = lambda phase, **details: seen.append((phase, details))
        line = self.updater._build_progress()
        for event in ({"action": "start", "id": 1, "type": 104}, {"action": "result", "id": 1, "type": 105, "fields": [3, 10, 1, 0]},
                      {"action": "msg", "level": 0, "msg": "\x1b[31merror:\x1b[0m broken"}):
            self.assertTrue(line("@nix " + json.dumps(event)))
        self.assertEqual(seen, [("building", {"done": 3, "total": 10})])
        drv = "/nix/store/" + "a" * 32 + "-tool-1.0.drv"
        for event in ({"action": "start", "id": 2, "type": 105, "fields": [drv, "", 1, 1]}, {"action": "stop", "id": 2}):
            line("@nix " + json.dumps(event))
        self.assertEqual(seen[1:], [("piece", {"paths": [drv], "fraction": 0}), ("piece", {"paths": [drv], "fraction": 1})])
        self.assertEqual(system.piece_name(drv), "tool-1.0")
        self.assertEqual(self.updater.log, ["error: broken"])


class NvidiaTest(unittest.TestCase):
    def test_signature_next_to_the_module(self):
        with tempfile.TemporaryDirectory() as folder:
            modules = Path(folder, "kernel-modules/lib/modules/7.3/video")
            modules.mkdir(parents=True)
            for name in ("nvidia.ko.cer", "nvidia.ko.xz", "nvidia-drm.ko.xz"):
                (modules / name).touch()

            def modinfo(command, **_):
                return mock.Mock(stdout="620.73\n" if command[-1].endswith("nvidia.ko.xz") else "")

            with mock.patch.object(system.subprocess, "run", modinfo), mock.patch.object(system, "_read", return_value="595.112"):
                self.assertEqual(system.nvidia_version(Path(folder)), "620.73")
                self.assertTrue(system.must_wait(Path(folder)))

    def test_failed_services_are_named(self):
        error = engine.Unclean("Updated", ["x", "warning: the following units failed: a.service, b.service"])
        self.assertIn("did not start again: a, b.", str(error))


class CleanupTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def test_versions_in_use_are_kept(self):
        for number in range(1, 13):
            (self.root / f"build{number}").mkdir()
            (self.root / f"system-{number}-link").symlink_to(self.root / f"build{number}")
        (self.root / "system").symlink_to("system-12-link")
        found = cleanup.old_generations(self.root / "system", self.root / "build3", self.root / "build5")
        self.assertEqual(found, [1, 2, 4, 6, 7])

    def test_linked_folders_are_left_alone(self):
        (self.root / "home/.npm").mkdir(parents=True)
        (self.root / "elsewhere").mkdir()
        (self.root / "home/.cargo").symlink_to(self.root / "elsewhere")
        (self.root / "elsewhere/git").mkdir()
        self.assertEqual(cleanup.folders([".npm", ".cargo", ".cargo/git"], self.root / "home"), [self.root / "home/.npm"])

    def test_empties_read_only_folders(self):
        (self.root / "mod/deep").mkdir(parents=True)
        (self.root / "mod/deep/file").write_text("x")
        (self.root / "mod/deep").chmod(0o500)
        cleanup.empty_folder(self.root)
        self.assertEqual(list(self.root.iterdir()), [])
