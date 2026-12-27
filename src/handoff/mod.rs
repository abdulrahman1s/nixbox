//! Hands links to an app that already runs as its own user, without building a
//! second sandbox for a process that would only pass them on and end.
//!
//! `ask` runs in the session, `serve` as the app's user. Whatever `serve` does
//! not take is started the usual way, which also says why something is refused.
//! See nix/sandbox/separate-user.nix.

mod ask;
mod request;
mod serve;
mod singleton;

use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

use crate::utils::start_logging;

const USAGE: &str = "Hand links to an app that already runs as its own user.

  nixbox-handoff ask SOCKET [ARGUMENT…]    fails when the app must be started
  nixbox-handoff serve SETTINGS            with the listening socket as its input";

/// What `serve` answers when the app has taken the request.
const TAKEN: &[u8] = b"taken";

pub fn run(given: &[OsString]) -> ExitCode {
    start_logging("nixbox-handoff");
    let result = match given {
        [mode, socket, arguments @ ..] if mode == "ask" => ask::ask(Path::new(socket), arguments),
        [mode, settings] if mode == "serve" => serve::serve(Path::new(settings)),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Ordinary for `ask`: the app is not running yet.
            if given[0] == "ask" {
                log::debug!("{error}");
            } else {
                log::error!("{error}");
            }
            ExitCode::FAILURE
        }
    }
}
