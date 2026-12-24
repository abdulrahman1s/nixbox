import tempfile
import unittest
from pathlib import Path
from unittest import mock

from app_updates import engine, usage


class UsageTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def write(self, build_seconds, ticks):
        (self.root / "cpu.stat").write_text(f"usage_usec {int(build_seconds * 1e6)}\nuser_usec 0\n")
        (self.root / "memory.stat").write_text("anon 4096\nfile 999\n")
        (self.root / "meminfo").write_text("MemTotal:       1000 kB\nMemAvailable:    600 kB\n")
        (self.root / "stat").write_text("cpu  " + " ".join(map(str, ticks)) + "\ncpu0 1\n")

    def test_rates(self):
        clock, own = mock.patch.object(usage.time, "monotonic"), mock.patch.object(usage.os, "times")
        with clock as clock, own as own:
            own.return_value = mock.Mock(user=0, system=0, children_user=0, children_system=0)
            clock.return_value = 10
            self.write(100, [0] * 8)
            monitor = usage.Monitor(self.root, self.root)
            clock.return_value = 12
            self.write(106, [50, 0, 25, 20, 5, 0, 0, 0])
            now = monitor.read()
        self.assertEqual((now.build_cores, now.build_memory, now.cpu), (3.0, 4096, 0.75))
        self.assertEqual((now.memory, now.memory_total), (400 * 1024, 1000 * 1024))

    def test_limits_are_saved(self):
        with mock.patch.object(engine, "state_path", return_value=self.root / "state"):
            self.assertEqual(engine.load_limits(), (0, 0))
            engine.save_limits(2_000_000, 1)
            self.assertEqual(engine.load_limits(), (2_000_000, 1))
