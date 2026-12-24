import contextlib
import sqlite3
import subprocess
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

from app_updates import cleanup, generations


class GenerationsTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        for number in (1, 2, 3, 10):
            system = self.root / f"v{number}"
            (system / "kernel-modules/lib/modules/7.3.8-cachyos").mkdir(parents=True)
            (system / "nixos-version").write_text("27.05.20261201.c555305\n")
            (self.root / f"system-{number}-link").symlink_to(system)
        self.profile = self.root / "system"
        self.profile.symlink_to("system-10-link")

    def listed(self, running="v10", booted="v10"):
        return generations.listed(self.profile, self.root / running, self.root / booted)

    def store(self, paths, refs):
        """paths: {name: (size, deriver)}"""
        database = self.root / "db.sqlite"
        ids = {name: place for place, name in enumerate(paths, 1)}
        with contextlib.closing(sqlite3.connect(database)) as store, store:
            store.execute("CREATE TABLE ValidPaths (id, path, narSize, deriver)")
            store.execute("CREATE TABLE Refs (referrer, reference)")
            store.executemany("INSERT INTO ValidPaths VALUES (?, ?, ?, ?)", [(ids[name], name, size, deriver) for name, (size, deriver) in paths.items()])
            store.executemany("INSERT INTO Refs VALUES (?, ?)", [(ids[user], ids[used]) for user, used in refs])
        return database

    def test_list(self):
        found = self.listed(running="v3", booted="v2")
        self.assertEqual([generation.number for generation in found], [10, 3, 2, 1])
        self.assertEqual([generation.state for generation in found], ["After a restart", "Running now", "Until the restart", ""])
        self.assertEqual([generation.free for generation in found], [False, False, False, True])
        self.assertEqual((found[0].system, found[0].kernel), ("NixOS 27.05, packages from 2026-12-01", "7.3.8"))

    def test_the_same_system_twice_is_in_use_once(self):
        (self.root / "system-4-link").symlink_to(self.root / "v10")
        (self.root / "system-11-link").symlink_to(self.root / "v10")
        self.assertEqual([generation.number for generation in self.listed() if not generation.free], [10])

    def test_what_versions_free(self):
        database = self.store(
            {"s1": (1, None), "s2": (2, None), "s3": (4, None), "old": (10, None), "all": (100, "made"), "made": (1000, None), "dead": (5, None), "app": (50, None)},
            [("s1", "old"), ("s2", "old"), ("s1", "all"), ("s2", "all"), ("s3", "all"), ("s2", "app"), ("app", "all"), ("all", "all")])
        found = generations.usage([(1, "s1"), (2, "s2"), (3, "s3"), (None, "app"), (None, "gone")], database)
        self.assertEqual(found.freed([1]), (1, 1))
        self.assertEqual(found.freed([1, 2]), (3, 13))  # `old` only comes free with both
        self.assertEqual(found.freed([1, 2, 3]), (4, 17))  # another root holds the rest
        self.assertEqual(found.freed([]), (0, 0))
        self.assertEqual(found.unused, (1, 5))
        self.assertEqual(found.whole, {1: 1111, 2: 1162, 3: 1104})

    def test_roots(self):
        place = self.profile
        for quote in ('"', ""):
            output = f"{quote}{place}-7-link{quote} -> /nix/store/a\n{quote}{{censored}}{quote} -> /nix/store/b/bin/x\nnoise\n"
            with mock.patch.object(subprocess, "run", return_value=mock.Mock(stdout=output, returncode=0)):
                self.assertEqual(generations.roots(place), [(7, "/nix/store/a"), (None, "/nix/store/b")])
        with mock.patch.object(subprocess, "run", return_value=mock.Mock(stdout="", returncode=0)), self.assertRaises(OSError):
            generations.roots(place)

    def test_texts(self):
        self.assertEqual(generations.spans([5, 1, 2, 3, 8, 9]), "1–3, 5 and 8, 9")
        self.assertEqual(generations.spans([4]), "4")
        now = time.mktime((2026, 1, 1, 12, 0, 0, 0, 0, -1))
        self.assertEqual(generations.day(now - 3600, now), "Today, 11:00")
        self.assertEqual(generations.day(now - 86400, now), "Yesterday, 12:00")
        self.assertEqual(generations.day(now - 3 * 86400, now), "29 Dec 2025, 12:00")

    def test_only_versions_still_free_are_deleted(self):
        item, ran = cleanup.Item("versions", "", "", "", targets=[1, 3, 77]), []
        with mock.patch.object(generations, "listed", return_value=self.listed(running="v3")), \
                mock.patch.object(cleanup, "_privileged", side_effect=lambda job, script, *rest: ran.append((script, rest[1:])) or True):
            cleanup.clean(item, cleanup.Job())
            item.targets = [3, 10]
            with self.assertRaises(cleanup.CleanError):
                cleanup.clean(item, cleanup.Job())
        self.assertEqual(ran, [(cleanup.REMOVE_GENERATIONS, ("1",))])
