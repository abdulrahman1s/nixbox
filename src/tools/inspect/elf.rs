//! What readelf says about a program.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use crate::utils::text::{captures, find_all, group, regex};
use crate::utils::{Error, Result, process};

pub const MAGIC: &[u8] = b"\x7fELF";

/// Larger programs are not searched for names.
const MAX_SEARCHED: u64 = 400_000_000;
const MAX_NAMES: usize = 60;

fn output(program: &str, option: &[&str], file: &Path) -> Result<String> {
    process::run(Command::new(program).args(option).arg(file))
        .map(|output| output.out)
        .map_err(|error| Error::new(format!("{program} cannot be run: {error}")))
}

pub fn end_of_sections(file: &Path) -> Result<u64> {
    let header = output("readelf", &["-hW"], file)?;
    parse_end_of_sections(&header).ok_or_else(|| {
        Error::new("the AppImage has no section table, so its files cannot be found")
    })
}

fn parse_end_of_sections(header: &str) -> Option<u64> {
    let number = |name: &str| {
        let line = header
            .lines()
            .find_map(|line| line.trim().strip_prefix(name))?;
        line.split_whitespace().next()?.parse::<u64>().ok()
    };
    let size =
        number("Size of section headers:")?.checked_mul(number("Number of section headers:")?)?;
    number("Start of section headers:")?.checked_add(size)
}

pub fn needed(file: &Path) -> Result<Vec<String>> {
    Ok(parse_needed(&output("readelf", &["-dW"], file)?))
}

fn parse_needed(dynamic: &str) -> Vec<String> {
    find_all(regex!(r"\(NEEDED\).*?\[([^\]]+)\]"), dynamic)
        .map(|found| group(&found, 1).to_owned())
        .collect()
}

fn names_in(text: &str) -> BTreeSet<&str> {
    find_all(regex!(r"\blib[A-Za-z0-9_+.-]+\.so(?:\.\d+)*\b"), text)
        .map(|found| group(&found, 0))
        .collect()
}

pub fn describe(file: &Path, name: &str) -> Result<String> {
    let headers = output("readelf", &["-lW"], file)?;
    let interpreter = captures(regex!(r"interpreter: ([^\]]+)"), &headers)
        .map_or("none (static, or a library)", |found| group(&found, 1));
    let needed = needed(file)?;
    let needed = if needed.is_empty() {
        "nothing".into()
    } else {
        needed.join(" ")
    };

    let mut text = format!("\n[{name}]\ninterpreter: {interpreter}\nneeds: {needed}\n");
    if file.metadata()?.len() < MAX_SEARCHED {
        let strings = output("strings", &["-n", "8"], file)?;
        let names: Vec<&str> = names_in(&strings).into_iter().take(MAX_NAMES).collect();
        let names = if names.is_empty() {
            "none".into()
        } else {
            names.join(" ")
        };
        text += &format!("library names in its text, possibly loaded while running: {names}\n");
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_of_readelf() {
        let header = "  Start of section headers:          1000 (bytes into file)\n  \
                      Size of section headers:           64 (bytes)\n  \
                      Number of section headers:         3\n";
        assert_eq!(parse_end_of_sections(header), Some(1192));
        assert_eq!(parse_end_of_sections("Start of section headers: 5"), None);

        let dynamic = " 0x01 (NEEDED)  Shared library: [libc.so.6]\n \
                       0x0e (SONAME)  Library soname: [libx.so]\n \
                       0x01 (NEEDED)  Shared library: [libm.so.6]\n";
        assert_eq!(parse_needed(dynamic), ["libc.so.6", "libm.so.6"]);
    }

    #[test]
    fn names_of_libraries() {
        assert_eq!(
            names_in("dlopen libvulkan.so.1\nlibGL.so libvulkan.so.1 library.txt")
                .into_iter()
                .collect::<Vec<_>>(),
            ["libGL.so", "libvulkan.so.1"]
        );
    }
}
