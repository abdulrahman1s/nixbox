use std::fs::File;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::utils::{Error, Result};

/// How long Chromium itself waits for a running browser.
pub const PATIENCE: Duration = Duration::from_secs(20);
/// Chromium drops anything over 32 KiB.
const LIMIT: usize = 30 * 1024;

/// Where Chromium, and every app made of it, listens for its next start.
#[derive(Debug, Deserialize)]
pub struct Singleton {
    /// The profile. It holds a link to the socket, as the app sees it.
    pub profile: PathBuf,
    /// The app's TMPDIR as the app sees it,
    pub inside: PathBuf,
    /// and where that folder really is.
    pub outside: PathBuf,
}

impl Singleton {
    fn socket(&self) -> Result<PathBuf> {
        let link = std::fs::read_link(self.profile.join("SingletonSocket"))?;
        let below = link
            .strip_prefix(&self.inside)
            .ok()
            .filter(|path| {
                path.components()
                    .all(|part| matches!(part, Component::Normal(_)))
            })
            .ok_or_else(|| Error::new("the app listens somewhere else"))?;
        Ok(self.outside.join(below))
    }

    fn connect(&self) -> Result<UnixStream> {
        let socket = self.socket()?;
        let (Some(folder), Some(name)) = (socket.parent(), socket.file_name()) else {
            return Err(Error::new("the app listens nowhere"));
        };
        // The whole path is too long for the address of a socket.
        let folder = File::open(folder)?;
        let short = Path::new("/proc/self/fd").join(folder.as_raw_fd().to_string());
        Ok(UnixStream::connect(short.join(name))?)
    }

    /// Fails unless the app says that it has taken the arguments.
    pub fn send(&self, arguments: &[String]) -> Result<()> {
        // The working directory and the program's name come first.
        let message = ["START", "/", "handoff"]
            .into_iter()
            .chain(arguments.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join("\0");
        if message.len() > LIMIT {
            return Err(Error::new("too much for the app"));
        }

        let mut app = self.connect()?;
        app.set_read_timeout(Some(PATIENCE))?;
        app.set_write_timeout(Some(PATIENCE))?;
        app.write_all(message.as_bytes())?;
        app.shutdown(Shutdown::Write)?;
        let mut answer = Vec::new();
        app.take(16).read_to_end(&mut answer)?;
        // SHUTDOWN when it is about to end.
        if answer == b"ACK" {
            Ok(())
        } else {
            Err(Error::new("the app did not take it"))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;
    use std::thread::{JoinHandle, spawn};

    use super::*;

    /// A profile, deeper than the address of a socket may be long.
    struct Fake {
        root: PathBuf,
        singleton: Singleton,
    }

    impl Fake {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("nixbox-{name}-{}", std::process::id()));
            let profile = root.join("deep".repeat(30));
            let outside = profile.join("tmp");
            std::fs::create_dir_all(outside.join("app")).unwrap();
            let inside = "/run/app".into();
            let singleton = Singleton {
                profile,
                inside,
                outside,
            };
            Self { root, singleton }
        }

        fn link(&self, target: &str) {
            let link = self.singleton.profile.join("SingletonSocket");
            let _ = std::fs::remove_file(&link);
            symlink(target, link).unwrap();
        }

        fn listen(&self) -> UnixListener {
            self.link("/run/app/app/socket");
            let folder = File::open(self.singleton.outside.join("app")).unwrap();
            let short = format!("/proc/self/fd/{}/socket", folder.as_raw_fd());
            UnixListener::bind(short).unwrap()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn answer(listener: UnixListener, answer: &'static [u8]) -> JoinHandle<String> {
        spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            let mut message = String::new();
            connection.read_to_string(&mut message).unwrap();
            connection.write_all(answer).unwrap();
            message
        })
    }

    #[test]
    fn the_running_app_gets_the_arguments() {
        let fake = Fake::new("taken");
        let app = answer(fake.listen(), b"ACK");
        fake.singleton.send(&["a".into(), "b c".into()]).unwrap();
        assert_eq!(app.join().unwrap(), "START\0/\0handoff\0a\0b c");
    }

    #[test]
    fn an_app_that_ends_does_not_take_them() {
        let fake = Fake::new("ending");
        let app = answer(fake.listen(), b"SHUTDOWN");
        assert!(fake.singleton.send(&[]).is_err());
        app.join().unwrap();
    }

    #[test]
    fn a_closed_app_is_noticed() {
        let fake = Fake::new("closed");
        assert!(fake.singleton.send(&[]).is_err(), "no link");
        drop(fake.listen());
        assert!(fake.singleton.send(&[]).is_err(), "a socket left behind");
    }

    #[test]
    fn too_much_is_not_sent() {
        let fake = Fake::new("long");
        let _listener = fake.listen();
        assert!(fake.singleton.send(&["a".repeat(LIMIT)]).is_err());
    }

    #[test]
    fn a_link_leads_nowhere_else() {
        let fake = Fake::new("elsewhere");
        for target in [
            "/run/user/1000/bus",
            "/run/app/../user/1000/bus",
            "/run/app/app/../../../socket",
            "/run/application/socket",
            "app/socket",
            "",
        ] {
            if !target.is_empty() {
                fake.link(target);
            }
            assert!(fake.singleton.socket().is_err(), "{target}");
        }
        fake.link("/run/app/app/socket");
        let wanted = fake.singleton.outside.join("app/socket");
        assert_eq!(fake.singleton.socket().unwrap(), wanted);
    }
}
