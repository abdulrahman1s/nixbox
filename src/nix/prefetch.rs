use std::process::Command;

use crate::utils::{Error, Result, http, json as js, last_chars, process};

/// The hash of an address. `unpack`: as fetchFromGitHub has it, which then
/// finds it in the store.
pub fn prefetch_hash(url: &str, unpack: bool) -> Result<String> {
    #[cfg(test)]
    if let Some(answer) = tests::ANSWER.get() {
        return Ok(answer(url, unpack));
    }

    let mut command = Command::new("nix");
    command.args(["store", "prefetch-file", "--json"]);
    if unpack {
        command.args(["--unpack", "--name", "source"]);
    }
    let output = process::run(command.arg(url))
        .map_err(|error| Error::new(format!("cannot start nix: {error}")))?;
    if !output.success() {
        let reason = last_chars(output.err.trim(), 300);
        return Err(Error::new(format!("cannot download {url}: {reason}")));
    }
    let answer = http::parse_json(url, output.out.as_bytes())?;
    Ok(js::text(&answer, "hash").to_owned())
}

#[cfg(test)]
pub mod tests {
    use std::cell::Cell;

    type Answer = fn(&str, bool) -> String;

    thread_local! {
        /// Stands in for the download.
        pub static ANSWER: Cell<Option<Answer>> = const { Cell::new(None) };
    }
}
