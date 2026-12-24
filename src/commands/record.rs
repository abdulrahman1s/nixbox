//! `nixbox-record`: writes the activity history, see the module.

use std::process::ExitCode;

use crate::config::paths::state_path;
use crate::recorder;
use crate::utils::start_logging;

pub fn run() -> ExitCode {
    start_logging("nixbox-record");
    match recorder::run_forever(&state_path()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log::error!("{error}");
            ExitCode::FAILURE
        }
    }
}
