//! Start a sandboxed app once where nobody sees it, and tell what happened.
//!
//! The app gets its real sandbox, but everything around it is private and
//! thrown away afterwards: a compositor without a screen, a D-Bus session, a
//! runtime directory (so no sound server and no keyring) and an empty home
//! folder. nix/added-apps.nix leaves the camera, sound and USB out of this
//! sandbox.
//!
//! The program calls itself twice: in the private session, and from the
//! compositor, which only tells its own children where it listens.

mod compositor;
mod group;
mod inside;
mod outside;

use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::utils::{Error, Result, json as js, start_logging};

/// For a window to open.
const WAIT: Duration = Duration::from_secs(25);
/// For it to stay open.
const SETTLE: Duration = Duration::from_secs(3);

const INSIDE: &str = "--inside";
const SESSION: &str = "--session";

#[derive(Debug, Default, Serialize, Deserialize)]
struct Report {
    /// Whether the app could be started at all.
    tried: bool,
    window: bool,
    /// None while it runs; negative for a signal.
    exit: Option<i32>,
    log: String,
}

static STOPPED: AtomicBool = AtomicBool::new(false);

/// Whether somebody wants the trial to end.
fn stopped() -> bool {
    STOPPED.load(Ordering::Relaxed)
}

fn heed_signals() -> Result<()> {
    ctrlc::set_handler(|| STOPPED.store(true, Ordering::Relaxed))
        .map_err(|error| Error::new(format!("signals cannot be handled: {error}")))
}

pub fn run(given: &[OsString]) -> ExitCode {
    start_logging("nixbox-try");
    let done = match given {
        [step, file] if step == SESSION => compositor::write_session(Path::new(file)),
        [step, program, report] if step == INSIDE => heed_signals()
            .and_then(|()| inside::try_app(Path::new(program)))
            .and_then(|found| Ok(std::fs::write(report, js::to_line(&found))?)),
        [program] => heed_signals()
            .and_then(|()| outside::try_app(Path::new(program)))
            .map(|found| println!("{}", js::to_line(&found))),
        _ => Err(Error::new(
            "nixbox-try <program>: start it on a hidden screen, and print one line of JSON",
        )),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log::error!("{error}");
            ExitCode::FAILURE
        }
    }
}
