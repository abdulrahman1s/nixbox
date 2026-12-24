//! What runs in the private session.

use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::compositor::{self, Compositor};
use super::group::Group;
use super::{Report, SETTLE, WAIT, stopped};
use crate::utils::{Error, Result, last_chars};

pub fn try_app(program: &Path) -> Result<Report> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or_else(|| Error::new("XDG_RUNTIME_DIR is not set"))?;
    let runtime = Path::new(&runtime);

    let compositor = match Compositor::start(runtime)? {
        Ok(compositor) => compositor,
        Err(log) => {
            return Ok(Report {
                log: last_chars(&log, 2000).into(),
                ..Report::default()
            });
        }
    };

    let log = runtime.join("app.log");
    let mut app =
        Group::spawn(compositor::logged(Command::new(program), &log)?.envs(&compositor.session))?;
    let mut report = Report {
        tried: true,
        ..Report::default()
    };
    let (end, mut seen) = (Instant::now() + WAIT, None);
    while Instant::now() < end && !stopped() {
        if let Some(status) = app.ended() {
            report.exit = status
                .code()
                .or_else(|| status.signal().map(|signal| -signal));
            break;
        }
        if compositor.has_window() {
            report.window = true;
            if seen.get_or_insert_with(Instant::now).elapsed() >= SETTLE {
                break;
            }
        }
        sleep(Duration::from_millis(300));
    }
    drop(app);
    report.log = last_chars(&compositor::read_log(&log), 6000).into();
    Ok(report)
}
