//! Requests. Every one gives up on a connection that is silent for a while,
//! but never on one that is only slow.

use std::io::Read;
use std::sync::LazyLock;
use std::time::Duration;

use serde_json::Value;
use ureq::config::{Config, RedirectAuthHeaders};
use ureq::http::{Request, Response};
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, Body};

use crate::utils::{Error, Headers, Result};

pub const TIMEOUT: Duration = Duration::from_secs(20);

const USER_AGENT: &str = "nixbox";

const ATTEMPTS: u64 = 3;

/// A large system update asks its caches for thousands of small files, and most
/// of the time goes into connecting, so connections are kept.
const KEPT: usize = 32;

fn build_agent(redirects: u32) -> Agent {
    let config: Config = Agent::config_builder()
        .user_agent(USER_AGENT)
        .http_status_as_error(false)
        .max_redirects(redirects)
        .max_redirects_will_error(false)
        // A login never goes to another host.
        .redirect_auth_headers(RedirectAuthHeaders::SameHost)
        .timeout_connect(Some(TIMEOUT))
        .timeout_per_read(Some(TIMEOUT))
        .timeout_per_write(Some(TIMEOUT))
        .timeout_recv_response(Some(TIMEOUT))
        .max_idle_connections(KEPT * 2)
        .max_idle_connections_per_host(KEPT)
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build();
    config.into()
}

static AGENT: LazyLock<Agent> = LazyLock::new(|| build_agent(10));

static STAYING: LazyLock<Agent> = LazyLock::new(|| build_agent(0));

fn connection_error(error: impl std::fmt::Display) -> Error {
    Error::Connection(error.to_string())
}

fn status_error(code: u16) -> Error {
    Error::Status {
        code,
        message: format!("the server answered {code}"),
    }
}

fn send(
    agent: &Agent,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
) -> Result<Response<Body>> {
    let mut request = Request::builder().method(method).uri(url);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    // Only GitHub's own API gets the token, never a download or another host.
    if url.starts_with("https://api.github.com/")
        && let Some(token) = std::env::var("GITHUB_TOKEN")
            .ok()
            .filter(|token| !token.is_empty())
    {
        request = request.header("Authorization", format!("Bearer {token}"));
    }
    let sent = match body {
        Some(data) => request.body(data).map(|request| agent.run(request)),
        None => request.body(()).map(|request| agent.run(request)),
    };
    sent.map_err(connection_error)?.map_err(connection_error)
}

fn check_status(response: Response<Body>) -> Result<Response<Body>> {
    let code = response.status().as_u16();
    if (200..300).contains(&code) {
        Ok(response)
    } else {
        Err(status_error(code))
    }
}

pub fn open(url: &str, headers: &[(String, String)]) -> Result<Response<Body>> {
    check_status(send(&AGENT, "GET", url, headers, None)?)
}

/// The whole answer. `post` is sent to the address.
pub fn read(url: &str, headers: &[(String, String)], post: Option<&[u8]>) -> Result<Vec<u8>> {
    // A release with many files is described in megabytes of JSON.
    let mut all = headers.to_vec();
    all.push(("Accept-Encoding".into(), "gzip".into()));
    let response = check_status(send(
        &AGENT,
        if post.is_some() { "POST" } else { "GET" },
        url,
        &all,
        post,
    )?)?;
    let packed = header(&response, "content-encoding") == Some("gzip");
    let (mut data, body) = (Vec::new(), response.into_body().into_reader());
    if packed {
        flate2::read::MultiGzDecoder::new(body)
            .read_to_end(&mut data)
            .map_err(connection_error)?;
    } else {
        let mut body = body;
        body.read_to_end(&mut data).map_err(connection_error)?;
    }
    Ok(data)
}

/// The headers of a page, without following it elsewhere.
pub fn head(url: &str) -> Result<Response<Body>> {
    check_status(send(&AGENT, "HEAD", url, &[], None)?)
}

/// Where a page leads, None when it leads nowhere.
pub fn redirect(url: &str) -> Result<Option<String>> {
    let response = send(&STAYING, "HEAD", url, &[], None)?;
    match response.status().as_u16() {
        301 | 302 => Ok(header(&response, "location").map(str::to_owned)),
        200..=299 => Ok(None),
        code => Err(status_error(code)),
    }
}

pub fn header<'a>(response: &'a Response<Body>, name: &str) -> Option<&'a str> {
    response.headers().get(name)?.to_str().ok()
}

pub fn content_length(response: &Response<Body>) -> Option<u64> {
    header(response, "content-length")?.trim().parse().ok()
}

/// Run a small request again when the connection drops or the server fails.
pub fn retry<T>(request: impl Fn() -> Result<T>) -> Result<T> {
    let mut attempt = 1;
    loop {
        match request() {
            Err(error) if error.status().is_some_and(|code| code < 500) => return Err(error),
            Err(_) if attempt < ATTEMPTS => {
                std::thread::sleep(Duration::from_secs(attempt));
                attempt += 1;
            }
            answer => return answer,
        }
    }
}

/// The whole answer, asked for again when that can help.
pub fn request(url: &str, headers: Headers, post: Option<&[u8]>) -> Result<Vec<u8>> {
    retry(|| read(url, &headers, post)).map_err(|error| match error.status() {
        Some(403 | 429) if url.contains("api.github.com") => Error::Status {
            code: 403,
            message: "GitHub's hourly request limit is used up; try again later".into(),
        },
        Some(code) => Error::Status {
            code,
            message: format!("{url} answered {code}"),
        },
        None => Error::Connection(format!("cannot reach {}; check your connection", host(url))),
    })
}

pub fn get(url: &str) -> Result<Vec<u8>> {
    request(url, Headers::new(), None)
}

pub fn get_json(url: &str) -> Result<Value> {
    parse_json(url, &get(url)?)
}

pub fn parse_json(url: &str, data: &[u8]) -> Result<Value> {
    serde_json::from_slice(data).map_err(|_| Error::new(format!("{url} is not valid JSON")))
}

/// Download size in bytes. Shown to the user, never relied on.
pub fn remote_size(url: &str) -> Option<u64> {
    content_length(&head(url).ok()?).filter(|size| *size > 0)
}

/// `text` for use inside an address.
pub fn encode(text: &str) -> String {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"_.-~".contains(&byte);
    text.bytes()
        .map(|byte| {
            if plain(byte) {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

pub fn decode(text: &str) -> String {
    let (bytes, mut found, mut at) = (text.as_bytes(), Vec::new(), 0);
    while at < bytes.len() {
        let code = (bytes[at] == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten()
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        found.push(code.unwrap_or(bytes[at]));
        at += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&found).into_owned()
}

/// The host of an address.
pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let place = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let place = place.rsplit('@').next().unwrap_or_default();
    place.split(':').next().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(encode("sha256-a+b="), "sha256-a%2Bb%3D");
        assert_eq!(
            (decode("a%20b%zz%"), decode("%C3%A9")),
            ("a b%zz%".into(), "é".into())
        );
        assert_eq!(
            [
                host("https://a.b/c"),
                host("https://u:p@a.b:80/c"),
                host("http://a.b?x")
            ],
            ["a.b"; 3]
        );
    }
}
