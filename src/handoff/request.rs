use std::io::Read;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use fancy_regex::Regex;
use serde::{Deserialize, Serialize};

use crate::utils::{Error, Result, is_match, regex};

const LIMIT: usize = 64 * 1024;

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub arguments: Vec<String>,
    /// Lets the app's window take the focus.
    #[serde(default)]
    pub activation: Option<String>,
}

impl Request {
    /// One line, all of it within `patience`.
    pub fn read(connection: &mut UnixStream, patience: Duration) -> Result<Self> {
        let deadline = Instant::now() + patience;
        let (mut data, mut chunk) = (Vec::new(), [0; 4096]);
        while data.last() != Some(&b'\n') {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::new("the request took too long"));
            }
            connection.set_read_timeout(Some(left))?;
            let count = connection.read(&mut chunk)?;
            if count == 0 || data.len() + count > LIMIT {
                return Err(Error::new("malformed request"));
            }
            data.extend_from_slice(&chunk[..count]);
        }
        // Without what serde says, which quotes the request.
        serde_json::from_slice(&data).map_err(|_| Error::new("malformed request"))
    }

    /// The arguments for the app, if all of them are harmless. The sender is any
    /// program of the desktop user.
    pub fn check(self, allowed: &[Regex]) -> Result<Vec<String>> {
        let harmless = |argument: &String| {
            // NUL separates the arguments on their way to the app.
            !argument.contains(char::is_control)
                && (is_match(regex!(r"\A(?i:https?)://"), argument)
                    || allowed.iter().any(|pattern| is_match(pattern, argument)))
        };
        if !self.arguments.iter().all(harmless) {
            return Err(Error::new("not a link or an allowed option"));
        }
        let activation = self
            .activation
            .filter(|token| is_match(regex!(r"\A[A-Za-z0-9_.,:@+-]{1,256}\z"), token))
            .map(|token| format!("--xdg-activation-token={token}"));
        Ok(activation.into_iter().chain(self.arguments).collect())
    }
}

/// `allowedArgs`, each for a whole argument.
pub fn whole(pattern: &str) -> Result<Regex> {
    Regex::new(&format!(r"\A(?:{pattern})\z"))
        .map_err(|error| Error::new(format!("{pattern} is no regular expression: {error}")))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn check(arguments: &[&str]) -> Result<Vec<String>> {
        let allowed =
            ["--incognito", "--app=https?://.+", "--one|--two"].map(|p| whole(p).unwrap());
        let arguments = arguments.iter().map(|&text| text.into()).collect();
        Request {
            arguments,
            activation: None,
        }
        .check(&allowed)
    }

    #[test]
    fn links_and_allowed_options_pass() {
        let given = [
            "https://example.org/?q=ä b",
            "HTTP://example.org",
            "--incognito",
            "--app=https://example.org/",
            "--two",
        ];
        assert_eq!(check(&given).unwrap(), given);
        assert!(check(&[]).unwrap().is_empty());
    }

    #[test]
    fn nothing_else_does() {
        for argument in [
            "",
            "--remote-debugging-port=9222",
            "--load-extension=/tmp",
            "--incognito=x",
            "--incognito --load-extension=/tmp",
            "x--incognito",
            "--one-more",
            "--app=file:///etc/passwd",
            " https://example.org",
            "javascript:alert(1)//https://example.org",
            "file:///etc/passwd",
            "chrome://settings",
            "/etc/passwd",
            "https:/example.org",
            "https://example.org\0--load-extension=/tmp",
            "--app=https://example.org\0--load-extension=/tmp",
            "--incognito\n",
            "\n--incognito",
            "https://example.org/\u{1b}[0m",
        ] {
            assert!(check(&[argument]).is_err(), "{argument:?}");
            assert!(check(&["https://example.org", argument]).is_err());
        }
    }

    #[test]
    fn only_a_plain_activation_token_is_passed_on() {
        let pass = |token: &str| {
            let activation = Some(token.into());
            let request = Request {
                arguments: vec![],
                activation,
            };
            request.check(&[]).unwrap()
        };
        assert_eq!(pass("niri_1-a"), ["--xdg-activation-token=niri_1-a"]);
        for token in ["", "a b", "a\0--load-extension=/tmp", "a\n", "a/b"] {
            assert!(pass(token).is_empty(), "{token:?}");
        }
    }

    fn read(sent: &[u8]) -> Result<Request> {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let sent = sent.to_vec();
        let sender = std::thread::spawn(move || {
            let _ = client.write_all(&sent);
            client
        });
        let read = Request::read(&mut server, Duration::from_millis(200));
        drop(server);
        sender.join().unwrap();
        read
    }

    #[test]
    fn a_request_is_one_line_of_limited_size() {
        let read_back = read(b"{\"arguments\": [\"a\"]}\n").unwrap();
        assert_eq!(read_back.arguments, ["a"]);
        assert!(read(b"{\"arguments\": []}").is_err(), "no end");
        assert!(read(b"[]\n").is_err());
        assert!(read(b"{\"arguments\": [1]}\n").is_err());
        assert!(read(b"{\"arguments\": [], \"cwd\": \"/\"}\n").is_err());
        assert!(read(b"\xff\n").is_err());
        assert!(read(&[b' '; LIMIT + 1]).is_err());
    }
}
