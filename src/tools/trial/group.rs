use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus};
use std::thread::sleep;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};

const PAUSE: Duration = Duration::from_millis(50);

/// A program with everything it starts, which ends with this value.
pub struct Group {
    leader: Child,
}

impl Group {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        let leader = command.process_group(0).spawn()?;
        Ok(Self { leader })
    }

    pub fn ended(&mut self) -> Option<ExitStatus> {
        self.leader.try_wait().ok().flatten()
    }

    /// Wait until the leader has ended, `most` has passed or `enough` says so.
    pub fn wait(&mut self, most: Duration, enough: impl Fn() -> bool) {
        let end = Instant::now() + most;
        while self.ended().is_none() && !enough() && Instant::now() < end {
            sleep(PAUSE);
        }
    }

    /// Ask all of them to end, and end those that do not.
    pub fn stop(&mut self, patience: Duration) {
        let group = Pid::from_child(&self.leader);
        let _ = kill_process_group(group, Signal::TERM);
        let end = Instant::now() + patience;
        while test_kill_process_group(group).is_ok() {
            // Reaped, or it would count as running.
            self.ended();
            if Instant::now() >= end {
                let _ = kill_process_group(group, Signal::KILL);
                let _ = self.leader.wait();
                return;
            }
            sleep(PAUSE);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.stop(Duration::from_secs(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Group {
        Group::spawn(Command::new("sh").args(["-c", script])).unwrap()
    }

    #[test]
    fn everything_ends() {
        let mut group = shell("sleep 60 & wait");
        let id = Pid::from_child(&group.leader);
        group.wait(Duration::from_millis(200), || false);
        assert!(group.ended().is_none());
        drop(group);
        assert!(test_kill_process_group(id).is_err());
    }

    #[test]
    fn whoever_does_not_listen_is_killed() {
        let mut group = shell("trap '' TERM; while :; do sleep 0.1; done");
        group.wait(Duration::from_millis(200), || false);
        group.stop(Duration::from_millis(200));
        assert!(group.ended().is_some());
    }

    #[test]
    fn waiting_ends_early() {
        let start = Instant::now();
        let mut group = shell("exit 3");
        group.wait(Duration::from_secs(30), || false);
        assert_eq!(group.ended().and_then(|status| status.code()), Some(3));
        shell("sleep 60").wait(Duration::from_secs(30), || true);
        assert!(start.elapsed() < Duration::from_secs(20));
    }
}
