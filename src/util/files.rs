//! Files that programs read and write.

use std::fs::{self};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::util::process;

/// What a link leads to in the end; a path that does not exist stays as it is.
pub fn resolved(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| fs::read_link(path).unwrap_or_else(|_| path.into()))
}

/// A text for a program to read. In a file, because a program that does not
/// read all of it would leave a pipe hanging.
pub fn given(text: &str) -> io::Result<Stdio> {
    if text.is_empty() {
        return Ok(Stdio::null());
    }
    let mut file = tempfile::tempfile()?;
    file.write_all(text.as_bytes())?;
    file.rewind()?;
    Ok(file.into())
}

/// A file for what a program says, and how to read it afterwards.
pub fn taken() -> io::Result<(Stdio, impl FnOnce() -> String)> {
    let mut file = tempfile::tempfile()?;
    let written = file.try_clone()?.into();
    Ok((written, move || {
        let mut text = Vec::new();
        let _ = file.rewind().and_then(|()| file.read_to_end(&mut text));
        process::lossy(text)
    }))
}
