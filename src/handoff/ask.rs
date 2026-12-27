use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use super::{TAKEN, request::Request, singleton};
use crate::utils::{Error, Result};

pub fn ask(socket: &Path, arguments: &[OsString]) -> Result<()> {
    let arguments = arguments
        .iter()
        .map(|argument| argument.to_str().map(str::to_owned))
        .collect::<Option<_>>()
        .ok_or_else(|| Error::new("an argument is no text"))?;
    let request = Request {
        arguments,
        activation: std::env::var("XDG_ACTIVATION_TOKEN").ok(),
    };
    let mut line = serde_json::to_vec(&request).map_err(|error| Error::new(error.to_string()))?;
    line.push(b'\n');

    let mut connection = UnixStream::connect(socket)?;
    // `serve` gives up first: two answers would open two windows.
    connection.set_read_timeout(Some(singleton::PATIENCE + Duration::from_secs(5)))?;
    connection.set_write_timeout(Some(Duration::from_secs(1)))?;
    connection.write_all(&line)?;
    let mut answer = Vec::new();
    connection.take(16).read_to_end(&mut answer)?;
    if answer == TAKEN {
        Ok(())
    } else {
        Err(Error::new("the app did not take it"))
    }
}
