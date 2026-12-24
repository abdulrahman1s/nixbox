"""CPU and memory use, of the Nix builds and of the whole computer."""

import os
import time
from dataclasses import dataclass
from pathlib import Path

# Every build runs below the daemon's service.
DAEMON = Path("/sys/fs/cgroup/system.slice/nix-daemon.service")


@dataclass
class Usage:
    build_cores: float  # cores' worth of time
    build_memory: int
    cpu: float  # 0 to 1, whole computer
    memory: int
    memory_total: int


def _fields(path):
    try:
        return dict(line.replace(":", "").split()[:2] for line in path.read_text().splitlines() if line.strip())
    except (OSError, ValueError):
        return {}


class Monitor:
    """`read()` averages since the previous call."""

    def __init__(self, cgroup=DAEMON, proc=Path("/proc")):
        self.cgroup, self.proc = cgroup, proc
        self.before = self._counters()

    def _counters(self):
        times = os.times()
        # Evaluation and downloads run in this app and the commands it starts.
        own = times.user + times.system + times.children_user + times.children_system
        builds = int(_fields(self.cgroup / "cpu.stat").get("usage_usec", 0)) / 1e6
        ticks = [int(value) for value in (self.proc / "stat").read_text().split("\n", 1)[0].split()[1:9]]
        idle = ticks[3] + ticks[4]
        return time.monotonic(), builds + own, sum(ticks), idle

    def read(self):
        now, (then, used, ticks, idle) = self._counters(), self.before
        self.before = now
        memory = _fields(self.proc / "meminfo")
        total = int(memory.get("MemTotal", 0)) * 1024
        spent = now[2] - ticks
        return Usage(
            build_cores=max(0.0, (now[1] - used) / max(now[0] - then, 0.001)),
            # Without the page cache, which is given back whenever needed.
            build_memory=int(_fields(self.cgroup / "memory.stat").get("anon", 0)),
            cpu=min(1.0, max(0.0, 1 - (now[3] - idle) / spent)) if spent else 0.0,
            memory=total - int(memory.get("MemAvailable", 0)) * 1024, memory_total=total)
