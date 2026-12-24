//! Programs that run while others wait for them.

use std::io;
use std::os::fd::OwnedFd;
use std::process::Child;

/// A program that can be stopped from another thread while one waits for it.
pub struct Process(OwnedFd);

impl Process {
    pub fn of(child: &Child) -> io::Result<Self> {
        let id = i32::try_from(child.id())
            .ok()
            .and_then(rustix::process::Pid::from_raw)
            .ok_or(io::ErrorKind::NotFound)?;
        Ok(Self(rustix::process::pidfd_open(
            id,
            rustix::process::PidfdFlags::empty(),
        )?))
    }

    pub fn running(&self) -> bool {
        // Readable once the process has ended.
        let mut asked = [rustix::event::PollFd::new(
            &self.0,
            rustix::event::PollFlags::IN,
        )];
        rustix::event::poll(&mut asked, Some(&rustix::event::Timespec::default()))
            .is_ok_and(|ended| ended == 0)
    }

    fn signal(&self, signal: rustix::process::Signal) {
        // One that has ended already needs none.
        let _ = rustix::process::pidfd_send_signal(&self.0, signal);
    }

    pub fn terminate(&self) {
        self.signal(rustix::process::Signal::TERM);
    }

    pub fn kill(&self) {
        self.signal(rustix::process::Signal::KILL);
    }
}
