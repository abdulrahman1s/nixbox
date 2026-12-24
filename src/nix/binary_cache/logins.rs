use std::collections::HashMap;
use std::fs::{self};
use std::process::Command;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;

use crate::utils::{Headers, http, process};

fn nix_setting(name: &str) -> String {
    process::run(Command::new("nix").args(["config", "show", name]))
        .map_or(String::new(), |done| done.out.trim().to_owned())
}

/// {host: (login, password)} of a netrc file.
fn parse_netrc(text: &str) -> HashMap<String, (String, String)> {
    let (mut found, mut host) = (HashMap::new(), None);
    let mut words = text
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(str::split_whitespace);
    while let Some(word) = words.next() {
        match word {
            "machine" => host = words.next().map(str::to_owned),
            "default" => host = None,
            "login" | "password" => {
                let value = words.next().unwrap_or_default().to_owned();
                if let Some(host) = &host {
                    let entry: &mut (String, String) = found.entry(host.clone()).or_default();
                    *(if word == "login" {
                        &mut entry.0
                    } else {
                        &mut entry.1
                    }) = value;
                }
            }
            _ => (),
        }
    }
    found
}

/// The addresses in Nix's order, with what each needs as a login.
pub fn fetch_caches() -> Vec<(String, Headers)> {
    let logins = parse_netrc(&fs::read_to_string(nix_setting("netrc-file")).unwrap_or_default());
    let addresses = nix_setting("substituters");
    let addresses = addresses.split_whitespace().map(|address| {
        address
            .split('?')
            .next()
            .unwrap_or_default()
            .trim_end_matches('/')
    });
    let headers = |address: &str| {
        let login = logins.get(http::host(address));
        login
            .map(|(name, password)| {
                (
                    "Authorization".into(),
                    format!(
                        "Basic {}",
                        BASE64_STANDARD.encode(format!("{name}:{password}"))
                    ),
                )
            })
            .into_iter()
            .collect()
    };
    addresses
        .filter(|address| address.starts_with("https://"))
        .map(|address| (address.to_owned(), headers(address)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logins_of_a_netrc_file() {
        let found = parse_netrc(
            "# x\nmachine a.b\n  login me\n  password secret\ndefault login other password none\nmachine c.d login x password y",
        );
        assert_eq!(
            (found.len(), &found["a.b"], &found["c.d"]),
            (
                2,
                &("me".into(), "secret".into()),
                &("x".into(), "y".into())
            )
        );
    }
}
