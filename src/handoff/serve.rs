use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::thread::Builder;
use std::time::Duration;

use fancy_regex::Regex;
use serde::Deserialize;

use super::TAKEN;
use super::request::{Request, whole};
use super::singleton::Singleton;
use crate::utils::{Error, Result};

#[derive(Deserialize)]
struct Settings {
    #[serde(rename = "allowedArgs")]
    allowed: Vec<String>,
    singleton: Singleton,
}

struct App {
    allowed: Vec<Regex>,
    singleton: Singleton,
}

impl App {
    fn read(file: &Path) -> Result<Self> {
        let settings: Settings = serde_json::from_slice(&std::fs::read(file)?)
            .map_err(|error| Error::new(format!("{}: {error}", file.display())))?;
        let allowed = settings.allowed.iter().map(|pattern| whole(pattern));
        Ok(Self {
            allowed: allowed.collect::<Result<_>>()?,
            singleton: settings.singleton,
        })
    }

    fn take(&self, connection: &mut UnixStream) -> Result<()> {
        let request = Request::read(connection, Duration::from_secs(1))?;
        self.singleton.send(&request.check(&self.allowed)?)?;
        connection.set_write_timeout(Some(Duration::from_secs(1)))?;
        Ok(connection.write_all(TAKEN)?)
    }
}

/// Until it is stopped. Closing a connection without an answer means no.
pub fn serve(settings: &Path) -> Result<()> {
    let app = Arc::new(App::read(settings)?);
    let listener = UnixListener::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    for connection in listener.incoming() {
        let (mut connection, app) = (connection?, Arc::clone(&app));
        let answering = Builder::new().spawn(move || {
            if let Err(error) = app.take(&mut connection) {
                log::debug!("{error}");
            }
        });
        // The service may have only so many at once.
        if let Err(error) = answering {
            log::warn!("busy: {error}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    #[test]
    fn a_refused_request_gets_no_answer() {
        let app = App {
            allowed: vec![],
            singleton: Singleton {
                profile: "/nonexistent".into(),
                inside: "/run/app".into(),
                outside: "/nonexistent/tmp".into(),
            },
        };
        for request in [
            "{\"arguments\": [\"--evil\"]}\n",
            "{\"arguments\": []}\n",
            "?\n",
        ] {
            let (mut client, mut server) = UnixStream::pair().unwrap();
            client.write_all(request.as_bytes()).unwrap();
            assert!(app.take(&mut server).is_err());
            drop(server);
            let mut answer = Vec::new();
            client.read_to_end(&mut answer).unwrap();
            assert!(answer.is_empty());
        }
    }
}
