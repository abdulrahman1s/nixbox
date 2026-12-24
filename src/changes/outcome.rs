//! How a change ends when it does not simply work.

use std::fs::{self};
use std::io::{self};
use std::path::Path;

use serde_json::Value;

use crate::apps::release::SourceError;
use crate::nix::control::Trouble;
use crate::util::text::{every, group, regex};

#[derive(Debug, Clone, PartialEq)]
pub struct UpdateError {
    pub message: String,
    /// Such as the end of a build log.
    pub details: String,
    /// Installed all the same, but services failed to restart.
    pub unclean: bool,
}

/// Why something did not run to its end.
#[derive(Debug, Clone, PartialEq)]
pub enum Stop {
    /// The user said so.
    Cancelled,
    Failed(UpdateError),
}

pub type Outcome<T> = Result<T, Stop>;

pub fn failed(message: impl Into<String>) -> Stop {
    failed_with(message, "")
}

pub fn failed_with(message: impl Into<String>, details: impl Into<String>) -> Stop {
    Stop::Failed(UpdateError { message: message.into(), details: details.into(), unclean: false })
}

/// Installed all the same, but services failed to restart.
pub fn unclean(done: &str, log: &[String]) -> Stop {
    let text = log.join("\n");
    let units = every(regex!("the following units failed: (.*)"), &text).last();
    let names: Vec<&str> = units.iter().flat_map(|found| group(found, 1).split(',')).map(|name| name.trim().trim_end_matches(".service")).collect();
    let services = if names.is_empty() { "Some services did not start again cleanly".into() } else { format!("These services did not start again: {}", names.join(", ")) };
    let message = format!("{done}. {services}. Restarting the computer usually fixes that.");
    Stop::Failed(UpdateError { message, details: tail(log), unclean: true })
}

/// What is shown of a log.
pub(crate) fn tail(log: &[String]) -> String {
    log[log.len().saturating_sub(60)..].join("\n")
}

impl std::fmt::Display for Stop {
    fn fmt(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str(match self {
            Stop::Cancelled => "Cancelled",
            Stop::Failed(error) => &error.message,
        })
    }
}

impl From<Trouble> for Stop {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::Stopped => Stop::Cancelled,
            Trouble::BadFile(reason) | Trouble::Failed(reason) => failed(reason),
        }
    }
}

impl From<SourceError> for Stop {
    fn from(error: SourceError) -> Self {
        failed(error.message)
    }
}

/// For files of the program's own work, where nothing sensible can be said.
impl From<io::Error> for Stop {
    fn from(error: io::Error) -> Self {
        failed(format!("A file could not be read or written: {error}"))
    }
}

pub fn read(file: &Path) -> Outcome<String> {
    fs::read_to_string(file).map_err(|error| failed(format!("{} cannot be read: {error}", file.display())))
}

pub fn read_json(file: &Path) -> Outcome<Value> {
    serde_json::from_str(&read(file)?).map_err(|error| failed(format!("{} cannot be read: {error}", file.display())))
}
