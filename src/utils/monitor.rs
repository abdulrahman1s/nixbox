use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::structures::Load;

/// Every build runs below the daemon's service.
const DAEMON: &str = "/sys/fs/cgroup/system.slice/nix-daemon.service";

/// USER_HZ, in which the kernel counts for programs.
const TICKS: f64 = 100.0;

struct Counters {
    time: Instant,
    /// Seconds of the builds, this program and the commands it started.
    used: f64,
    ticks: u64,
    idle: u64,
}

/// `read` averages since the previous call.
pub struct Monitor {
    cgroup: PathBuf,
    proc: PathBuf,
    before: Counters,
}

/// Lines such as `anon 4096` or `MemTotal: 1000 kB`.
fn fields(file: &Path) -> HashMap<String, u64> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let field = |line: &str| {
        let mut words = line.split_whitespace();
        let name = words.next()?.trim_end_matches(':').to_owned();
        Some((name, words.next()?.parse().ok()?))
    };
    text.lines().filter_map(field).collect()
}

fn count(cgroup: &Path, proc: &Path) -> Counters {
    let read = |name: &str| std::fs::read_to_string(proc.join(name)).unwrap_or_default();
    let builds = fields(&cgroup.join("cpu.stat"))
        .get("usage_usec")
        .map_or(0.0, |time| *time as f64 / 1e6);
    // Evaluation and downloads run here and in the commands started here. The
    // name of the program, in brackets, can hold spaces.
    let own = read("self/stat");
    let own: u64 = own
        .rsplit(')')
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .skip(11)
        .take(4)
        .filter_map(|ticks| ticks.parse::<u64>().ok())
        .sum();
    let ticks: Vec<u64> = read("stat")
        .lines()
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .skip(1)
        .take(8)
        .filter_map(|ticks| ticks.parse().ok())
        .collect();
    Counters {
        time: Instant::now(),
        used: builds + own as f64 / TICKS,
        ticks: ticks.iter().sum(),
        idle: ticks.iter().skip(3).take(2).sum(),
    }
}

impl Default for Monitor {
    fn default() -> Self {
        Self::new(DAEMON.into(), "/proc".into())
    }
}

impl Monitor {
    fn new(cgroup: PathBuf, proc: PathBuf) -> Self {
        let before = count(&cgroup, &proc);
        Self {
            cgroup,
            proc,
            before,
        }
    }

    pub fn read(&mut self) -> Load {
        let now = count(&self.cgroup, &self.proc);
        let before = std::mem::replace(&mut self.before, now);
        self.load_since(
            &before,
            self.before.time.duration_since(before.time).as_secs_f64(),
        )
    }

    fn load_since(&self, before: &Counters, seconds: f64) -> Load {
        let now = &self.before;
        let memory = fields(&self.proc.join("meminfo"));
        let amount = |name: &str| memory.get(name).copied().unwrap_or(0) * 1024;
        let spent = now.ticks.saturating_sub(before.ticks) as f64;
        let idle = now.idle.saturating_sub(before.idle) as f64;
        Load {
            build_cores: ((now.used - before.used) / seconds.max(0.001)).max(0.0),
            // Without the page cache, which is given back whenever needed.
            build_memory: fields(&self.cgroup.join("memory.stat"))
                .get("anon")
                .copied()
                .unwrap_or(0),
            cpu: if spent > 0.0 {
                (1.0 - idle / spent).clamp(0.0, 1.0)
            } else {
                0.0
            },
            memory: amount("MemTotal").saturating_sub(amount("MemAvailable")),
            memory_total: amount("MemTotal"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, build_seconds: u64, own: u64, ticks: &str) {
        let cpu = format!("usage_usec {}\nuser_usec 0\n", build_seconds * 1_000_000);
        std::fs::create_dir_all(root.join("self")).unwrap();
        for (name, text) in [
            ("cpu.stat", cpu),
            ("memory.stat", "anon 4096\nfile 999\n".into()),
            (
                "meminfo",
                "MemTotal:       1000 kB\nMemAvailable:    600 kB\n".into(),
            ),
            ("stat", format!("cpu  {ticks}\ncpu0 1\n")),
            (
                "self/stat",
                format!("7 (a b) c) S 1 2 3 4 5 6 7 8 9 10 {own} 0 0 0 20"),
            ),
        ] {
            std::fs::write(root.join(name), text).unwrap();
        }
    }

    #[test]
    fn rates() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        write(root, 100, 0, "0 0 0 0 0 0 0 0");
        let mut monitor = Monitor::new(root.into(), root.into());
        write(root, 105, 100, "50 0 25 20 5 0 0 0");
        let before = std::mem::replace(&mut monitor.before, count(root, root));
        assert_eq!(
            monitor.load_since(&before, 2.0),
            Load {
                build_cores: 3.0,
                build_memory: 4096,
                cpu: 0.75,
                memory: 400 * 1024,
                memory_total: 1000 * 1024,
            }
        );
    }
}
