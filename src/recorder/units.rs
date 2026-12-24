//! What an app uses: the figures of its control group and its network.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use super::names::Origin;
use crate::{structures::Figures, utils::process::run};

pub const CGROUPS: &str = "/sys/fs/cgroup";

pub fn read(path: impl AsRef<Path>) -> String {
    fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default()
}

/// The number behind `name` in lines of `name number`.
pub fn field(text: &str, name: &str) -> Option<f64> {
    text.lines().find_map(|line| {
        line.split_once(' ')
            .filter(|(found, _)| *found == name)?
            .1
            .trim()
            .parse()
            .ok()
    })
}

/// Bytes read and written, from io.stat. An encrypted disk counts again what
/// the disk below it counts, so only the lowest ones are added up.
pub fn disk_bytes(text: &str, stacked: impl Fn(&str) -> bool) -> (f64, f64) {
    let mut found = (0.0, 0.0);
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if parts.next().is_none_or(&stacked) {
            continue;
        }
        for (name, value) in parts.filter_map(|pair| pair.split_once('=')) {
            let value: f64 = value.parse().unwrap_or(0.0);
            match name {
                "rbytes" => found.0 += value,
                "wbytes" => found.1 += value,
                _ => (),
            }
        }
    }
    found
}

pub fn is_stacked(device: &str) -> bool {
    fs::read_dir(format!("/sys/dev/block/{device}/slaves"))
        .is_ok_and(|mut below| below.next().is_some())
}

/// Bytes received and sent, from /proc/<pid>/net/dev, without the loopback.
pub fn network_bytes(text: &str) -> (f64, f64) {
    let cards = text
        .lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.trim() != "lo");
    cards.fold((0.0, 0.0), |(received, sent), (_, figures)| {
        let numbers: Vec<f64> = figures
            .split_whitespace()
            .map_while(|number| number.parse().ok())
            .collect();
        (
            received + numbers.first().unwrap_or(&0.0),
            sent + numbers.get(8).unwrap_or(&0.0),
        )
    })
}

/// The control group of a process.
pub fn fetch_cgroup(process: &str) -> Option<PathBuf> {
    let text = read(format!("/proc/{process}/cgroup"));
    let path = text.lines().find_map(|line| line.strip_prefix("0::/"))?;
    Some(Path::new(CGROUPS).join(path))
}

pub fn fetch_network(process: &str) -> Option<u64> {
    Some(fs::metadata(format!("/proc/{process}/ns/net")).ok()?.ino())
}

/// Running totals of one start of an app.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Counters {
    pub cpu: Option<f64>,
    pub read: Option<f64>,
    pub written: Option<f64>,
    pub received: Option<f64>,
    pub sent: Option<f64>,
}

impl Counters {
    /// What was added since `before`. A counter that shrank began again.
    pub fn since(&self, before: &Counters) -> Figures {
        let grown = |new: Option<f64>, old: Option<f64>| {
            new.map(|new| {
                if new >= old.unwrap_or(0.0) {
                    new - old.unwrap_or(0.0)
                } else {
                    new
                }
            })
        };
        Figures {
            cpu: grown(self.cpu, before.cpu),
            read: grown(self.read, before.read),
            written: grown(self.written, before.written),
            received: grown(self.received, before.received),
            sent: grown(self.sent, before.sent),
            ..Figures::default()
        }
    }

    /// With the old values for what could not be read this time.
    pub fn or(self, before: &Counters) -> Counters {
        Counters {
            cpu: self.cpu.or(before.cpu),
            read: self.read.or(before.read),
            written: self.written.or(before.written),
            received: self.received.or(before.received),
            sent: self.sent.or(before.sent),
        }
    }
}

/// One start of one app: a control group with its processes.
pub struct Unit {
    pub app: String,
    pub origin: Origin,
    pub path: PathBuf,
    /// Names are used again, the number behind them is not.
    pub key: String,
    pub processes: Vec<String>,
}

pub fn processes_in(path: &Path, found: &mut Vec<String>) {
    found.extend(
        read(path.join("cgroup.procs"))
            .split_whitespace()
            .map(str::to_owned),
    );
    for entry in fs::read_dir(path).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            processes_in(&entry.path(), found);
        }
    }
}

impl Unit {
    /// None when it has ended.
    pub fn new(app: String, origin: Origin, path: PathBuf) -> Option<Self> {
        let key = format!(
            "{}:{}",
            path.file_name()?.to_string_lossy(),
            fs::metadata(&path).ok()?.ino()
        );
        let mut processes = Vec::new();
        processes_in(&path, &mut processes);
        (!processes.is_empty()).then_some(Unit {
            app,
            origin,
            path,
            key,
            processes,
        })
    }

    /// Without cached files, which are given back when others need the memory.
    pub fn memory(&self) -> Option<f64> {
        let all: f64 = read(self.path.join("memory.current")).trim().parse().ok()?;
        let parts = read(self.path.join("memory.stat"));
        Some(
            (all - field(&parts, "active_file").unwrap_or(0.0)
                - field(&parts, "inactive_file").unwrap_or(0.0))
            .max(0.0),
        )
    }

    pub fn counters(&self, own_network: Option<u64>) -> Counters {
        let mut found = Counters {
            cpu: field(&read(self.path.join("cpu.stat")), "usage_usec").map(|used| used / 1e6),
            ..Counters::default()
        };
        if let Ok(text) = fs::read_to_string(self.path.join("io.stat")) {
            let (read, written) = disk_bytes(&text, is_stacked);
            (found.read, found.written) = (Some(read), Some(written));
        }
        match self.origin {
            Origin::OwnUser => {
                let name = self.path.file_name().unwrap_or_default();
                let answer = run(Command::new("systemctl")
                    .arg("show")
                    .arg(name)
                    .arg("--property=IPIngressBytes,IPEgressBytes"))
                .unwrap_or_default()
                .out;
                // The largest number stands for "not counted".
                let number = |name: &str| {
                    answer
                        .lines()
                        .find_map(|line| line.strip_prefix(name)?.parse::<u64>().ok())
                        .filter(|number| *number != u64::MAX)
                };
                (found.received, found.sent) = (
                    number("IPIngressBytes=").map(|number| number as f64),
                    number("IPEgressBytes=").map(|number| number as f64),
                );
            }
            Origin::Sandbox => {
                let mut networks = BTreeMap::new();
                for process in &self.processes {
                    if let Some(network) = fetch_network(process) {
                        networks.entry(network).or_insert(process);
                    }
                }
                // The proxies of a sandbox are in the computer's own network.
                let own: Vec<_> = networks
                    .iter()
                    .filter(|(network, _)| Some(**network) != own_network)
                    .collect();
                if own_network.is_some() && !own.is_empty() {
                    let (received, sent) = own
                        .iter()
                        .map(|(_, process)| {
                            network_bytes(&read(format!("/proc/{process}/net/dev")))
                        })
                        .fold((0.0, 0.0), |all, one| (all.0 + one.0, all.1 + one.1));
                    (found.received, found.sent) = (Some(received), Some(sent));
                }
            }
            Origin::Window => (),
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_the_kernel() {
        let disks = "259:0 rbytes=100 wbytes=20 rios=1\n254:0 rbytes=100 wbytes=20 rios=1\n8:0\n";
        assert_eq!(disk_bytes(disks, |device| device == "254:0"), (100.0, 20.0));
        let cards = "Inter-|   Receive  |  Transmit\n face |bytes    packets|bytes\n    lo: 9 1 0 0 0 0 0 0 9 1\n  tap0: 1000 5 0 0 0 0 0 0 200 3 0 0\n";
        assert_eq!(network_bytes(cards), (1000.0, 200.0));
        assert_eq!(
            (
                field("usage_usec 5\nuser_usec 3", "user_usec"),
                field("", "x")
            ),
            (Some(3.0), None)
        );
    }

    #[test]
    fn counters_grow_or_begin_again() {
        let before = Counters {
            cpu: Some(5.0),
            received: Some(100.0),
            ..Counters::default()
        };
        let after = Counters {
            cpu: Some(7.0),
            received: Some(30.0),
            read: Some(4.0),
            ..Counters::default()
        };
        let new = after.since(&before);
        assert_eq!(
            (new.cpu, new.received, new.read, new.sent),
            (Some(2.0), Some(30.0), Some(4.0), None)
        );
        assert_eq!(Counters::default().or(&before), before);
    }
}
