//! Describe a release file for whoever packages it. Runs inside a Nix build
//! (nix/added-apps.nix), so the untrusted file is unpacked far from the user.

mod elf;
mod files;
mod report;
mod unpack;

use std::path::Path;
use std::process::ExitCode;

use crate::utils::start_logging;

pub fn run(given: &[&Path]) -> ExitCode {
    start_logging("nixbox-inspect");
    let [source] = given else {
        eprintln!(
            "nixbox-inspect <file or folder>: say what a release holds. Unpacks it into the current folder."
        );
        return ExitCode::FAILURE;
    };
    match unpack::unpack(source, Path::new("unpacked")).and_then(|found| report::describe(&found)) {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            log::error!("{error}\n{}", error.details());
            ExitCode::FAILURE
        }
    }
}
