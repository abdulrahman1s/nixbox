import contextlib
import shutil
import sqlite3
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

from app_updates import cleanup


class CleanupTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.home = Path(folder.name) / "home"
        (self.home / ".npm").mkdir(parents=True)
        (self.home / ".npm/file").write_bytes(b"x" * 2_000_000)

    def test_survey(self):
        with mock.patch.object(cleanup.Path, "home", return_value=self.home), \
                mock.patch.object(cleanup, "state_path", return_value=self.home / "state"), \
                mock.patch.object(cleanup, "dead_size", return_value=(12, 5000)), \
                mock.patch.object(cleanup, "old_generations", return_value=[1, 2]):
            items = {item.id: item for item in cleanup.survey()}
        self.assertEqual((items["store"].size, items["store"].count, items["store"].detail), (5000, 12, "12 packages"))
        self.assertEqual(items["generations"].targets, [1, 2])
        self.assertEqual(items["dev"].targets, [self.home / ".npm"])
        self.assertGreaterEqual(items["dev"].size, 2_000_000)
        self.assertTrue(items["nix-cache"].empty and items["own"].empty)

    def test_unused_packages(self):
        """Kept: roots, what they use, and the derivations of kept packages."""
        paths = {name: f"/nix/store/{name * 32}-x" for name in "abcdef"}
        database = self.home / "db.sqlite"
        with contextlib.closing(sqlite3.connect(database)) as store:
            store.execute("CREATE TABLE ValidPaths (id INTEGER PRIMARY KEY, path TEXT UNIQUE, narSize INTEGER, deriver TEXT)")
            store.execute("CREATE TABLE Refs (referrer INTEGER, reference INTEGER)")
            store.executemany("INSERT INTO ValidPaths VALUES (?, ?, ?, ?)", [
                (number, path, 10 ** number, paths["c"] if name == "b" else None) for number, (name, path) in enumerate(paths.items(), 1)])
            # a is a root and uses b, built by c, which needs d. e uses a.
            store.executemany("INSERT INTO Refs VALUES (?, ?)", [(1, 1), (1, 2), (3, 4), (5, 1)])
            store.commit()
        answer = mock.Mock(returncode=0, stdout=f"/proc/1/maps -> {paths['a']}\n{{lsof}} -> {paths['a']}/bin/x\n/home/x/result -> /tmp/x\n")
        with mock.patch.object(cleanup.subprocess, "run", return_value=answer):
            self.assertEqual(cleanup._count_unused(database), (2, 10 ** 5 + 10 ** 6))
        # Without roots everything would look unused; Nix is asked instead.
        with mock.patch.object(cleanup.subprocess, "run", return_value=mock.Mock(returncode=0, stdout="")), \
                mock.patch.object(cleanup, "_ask_unused", return_value=(1, 2)):
            self.assertEqual(cleanup.dead_size(), (1, 2))

    def test_links_are_not_followed(self):
        outside = self.home.parent / "outside"
        outside.mkdir()
        (self.home / ".cargo").symlink_to(outside)
        (outside / "registry").mkdir()
        self.assertEqual(cleanup.folders([".npm", ".cargo/registry", "missing"], self.home), [self.home / ".npm"])

    def test_generations_in_use_stay(self):
        profile = self.home / "system"
        for number in range(1, 9):
            (self.home / f"v{number}").mkdir()
            (self.home / f"system-{number}-link").symlink_to(self.home / f"v{number}")
        profile.symlink_to(self.home / "v8")
        self.assertEqual(cleanup.old_generations(profile, self.home / "v2", self.home / "v8"), [1, 3])

    def test_empty_folder_keeps_the_folder(self):
        cleanup.empty_folder(self.home / ".npm")
        self.assertEqual(list((self.home / ".npm").iterdir()), [])

    def test_leftovers(self):
        for name in (".config/Hex-Tool", ".local/share/org.hex.HexTool", ".config/hex-tools", ".hextool", ".cache/other"):
            (self.home / name).mkdir(parents=True)
        (self.home / ".local/state").mkdir()
        (self.home / ".local/state/hextool").symlink_to(self.home / ".cache")
        found = cleanup.leftovers({"hex-tool"}, [".local/share/own", ".cache/other"], self.home)
        self.assertEqual([str(folder.relative_to(self.home)) for folder, _size in found],
                         [".cache/other", ".config/Hex-Tool", ".hextool", ".local/share/org.hex.HexTool"])
        kept = self.home / "persist" / (self.home / ".hextool").relative_to("/")
        kept.mkdir(parents=True)
        cleanup.delete_folders([self.home / ".hextool"], self.home, self.home / "persist")
        self.assertFalse(kept.exists() or (self.home / ".hextool").exists())
        self.assertTrue((self.home / ".config/Hex-Tool").exists())

    def test_versions_that_hold_a_removed_app(self):
        profile, needs = self.home / "system", {"v1": {"/app"}, "v2": {"/app", "/x"}, "v3": {"/x"}, "v4": {"/x"}}
        for number in range(1, 5):
            (self.home / f"v{number}").mkdir()
            (self.home / f"system-{number}-link").symlink_to(self.home / f"v{number}")
        profile.symlink_to(self.home / "v4")
        with mock.patch.object(cleanup, "_closure", lambda path: needs[path.name]):
            item, running = cleanup.holding({"/app": 5_000_000, "/small": 10}, profile, self.home / "v4", self.home / "v4")
            self.assertEqual((item.targets, item.size, running), ([1, 2], 5_000_010, False))
            item, running = cleanup.holding({"/app": 5_000_000}, profile, self.home / "v4", self.home / "v2")  # booted
            self.assertEqual((item.targets, running), ([1], True))

    def run_as_user(self, tool, stop=False):
        """Clean the store with a stand-in for nix-store and without root."""
        tools = self.home / "bin"
        tools.mkdir(exist_ok=True)
        (tools / "nix-store").write_text(f"#!{shutil.which('bash')}\n{tool}\n")
        (tools / "nix-store").chmod(0o755)
        (tools / "bash").unlink(missing_ok=True)
        (tools / "bash").symlink_to(shutil.which("bash"))
        with mock.patch.multiple(cleanup, PKEXEC=shutil.which("env"), ROOT_ENV=(), BIN=str(tools)), \
                mock.patch.object(cleanup.shutil, "disk_usage", return_value=mock.Mock(free=5)):
            job = cleanup.Job(3)
            if stop:
                threading.Timer(0.3, job.stop).start()
            return job, cleanup.clean(cleanup.Item("store", "", "", ""), job)

    def test_progress(self):
        job, freed = self.run_as_user("echo 'finding garbage collector roots...' >&2; echo \"deleting '/nix/store/a'\" >&2; echo \"deleting '/nix/store/b'\" >&2")
        self.assertEqual((job.deleted, job.phase, freed), (2, "deleting", 0))

    def test_stop(self):
        start = time.monotonic()
        job, freed = self.run_as_user("echo \"deleting '/nix/store/a'\" >&2; exec sleep 20", stop=True)
        self.assertLess(time.monotonic() - start, 5)
        self.assertEqual((job.deleted, freed), (1, 0))

    def test_password_step(self):
        """A closed prompt is a no; anything else that fails is said aloud."""
        self.assertIsNone(self.run_as_user("exit 126")[1])
        for code in (127, 1):
            with self.assertRaisesRegex(cleanup.CleanError, "setuid"):
                self.run_as_user(f"echo must be setuid root >&2; exit {code}")
        self.assertEqual(cleanup.PKEXEC, "/run/wrappers/bin/pkexec")
