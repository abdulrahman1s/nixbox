//! The pinned apps, and where each one publishes its releases.
//!
//! nixbox-pin runs this in CI, so it uses nothing but Git, Nix and requests.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, LazyLock, RwLock};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use fancy_regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::http::{self, Fault, Headers};
use crate::json as js;
use crate::process;
use crate::settings::SETTINGS;
use crate::text::{captures, end, every, group, is, regex};

/// In the order in which the window lists them.
pub const CATEGORIES: [&str; 9] = ["AI", "Development", "Internet", "Media", "Office", "Games", "System", "Terminal", "Other"];
const VERSIONS: &str = r"\d+(?:\.\d+)+";

/// Which files hold the pins; the same one twice when there is only one.
pub fn local() -> &'static str {
    &SETTINGS.pins
}

pub fn shared() -> &'static str {
    SETTINGS.shared_pins.as_deref().filter(|file| !file.is_empty()).unwrap_or(local())
}

pub fn pin_files() -> Vec<&'static str> {
    if shared() == local() { vec![local()] } else { vec![shared(), local()] }
}

/// Apps added from the window, a folder each (add.rs, nix/added-apps.nix).
pub fn added_folder() -> &'static str {
    &SETTINGS.added_apps
}

/// A release that cannot be found or does not look as expected.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceError {
    pub message: String,
    /// What the server answered, when that is the reason.
    pub status: Option<u16>,
}

impl SourceError {
    pub fn new(message: impl Into<String>) -> Self {
        SourceError { message: message.into(), status: None }
    }
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str(&self.message)
    }
}

impl std::error::Error for SourceError {}

type Result<T> = std::result::Result<T, SourceError>;

fn wrong<T>(message: impl Into<String>) -> Result<T> {
    Err(SourceError::new(message))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Download {
    pub url: String,
    /// SRI
    pub hash: String,
    pub size: Option<u64>,
}

impl Download {
    /// The store name fetchurl gives the file, so a prefetch is reused.
    pub fn name(&self) -> &str {
        self.url.rsplit('/').next().unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notes {
    pub version: String,
    pub date: String,
    /// Markdown
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    /// What goes into the versions file.
    pub pin: Value,
    pub downloads: Vec<Download>,
}

// ── Asking ───────────────────────────────────────────────────

/// What an address answers; `post` is sent to it.
pub fn fetch_with(url: &str, headers: Headers, post: Option<&[u8]>) -> Result<Vec<u8>> {
    http::patiently(|| http::read(url, &headers, post)).map_err(|fault| match fault {
        Fault::Status(403 | 429) if url.contains("api.github.com") => {
            SourceError { message: "GitHub's hourly request limit is used up; try again later".into(), status: Some(403) }
        }
        Fault::Status(code) => SourceError { message: format!("{url} answered {code}"), status: Some(code) },
        Fault::Broken(_) => SourceError::new(format!("cannot reach {}; check your connection", http::host(url))),
    })
}

pub fn fetch(url: &str) -> Result<Vec<u8>> {
    fetch_with(url, Vec::new(), None)
}

pub fn parsed(url: &str, data: &[u8]) -> Result<Value> {
    serde_json::from_slice(data).map_err(|_| SourceError::new(format!("{url} is not valid JSON")))
}

pub fn fetch_json(url: &str) -> Result<Value> {
    parsed(url, &fetch(url)?)
}

/// Download size in bytes, or None. Shown to the user, never relied on.
pub fn remote_size(url: &str) -> Option<u64> {
    http::length(&http::head(url).ok()?).filter(|size| *size > 0)
}

/// A hexadecimal SHA-256 as Nix takes it.
pub fn sri(digest: &str) -> Result<String> {
    if !is(regex!(r"\A[0-9a-f]{64}\z"), digest) {
        return wrong("the release has no valid SHA-256 checksum");
    }
    Ok(format!("sha256-{}", BASE64_STANDARD.encode(from_hex(digest))))
}

pub fn from_hex(digits: &str) -> Vec<u8> {
    (0..digits.len() / 2).filter_map(|place| u8::from_str_radix(digits.get(place * 2..place * 2 + 2)?, 16).ok()).collect()
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `unpack`: as fetchFromGitHub has it, which then finds it in the store.
fn prefetch_hash(url: &str, unpack: bool) -> Result<String> {
    #[cfg(test)]
    if let Some(answer) = tests::prefetched(url, unpack) {
        return answer;
    }
    let mut command = Command::new("nix");
    command.args(["store", "prefetch-file", "--json"]);
    if unpack {
        command.args(["--unpack", "--name", "source"]);
    }
    let done = process::run(command.arg(url)).map_err(|error| SourceError::new(format!("cannot start nix: {error}")))?;
    if !done.worked() {
        return wrong(format!("cannot download {url}: {}", end(done.err.trim(), 300)));
    }
    let found = parsed(url, done.out.as_bytes())?;
    Ok(js::text(&found, "hash").to_owned())
}

// ── Versions ─────────────────────────────────────────────────

/// The numbers of a version, to compare them by. As text without leading
/// zeros, because some are longer than any number type.
pub fn version_key(version: &str) -> Vec<(usize, String)> {
    let numbers = version.split(|character: char| !character.is_ascii_digit()).filter(|digits| !digits.is_empty());
    numbers.map(|digits| digits.trim_start_matches('0')).map(|digits| (digits.len(), digits.to_owned())).collect()
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    version_key(candidate) > version_key(current)
}

fn newest<'a>(versions: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    // The first of equal ones.
    versions.into_iter().fold(None, |best, version| if best.is_none_or(|best| is_newer(version, best)) { Some(version) } else { best })
}

fn filled(template: &str, version: &str) -> String {
    template.replace("{v}", version)
}

/// Every released version of a GitHub repository, from its tags.
fn list_versions(repo: &str, tag: &str, pattern: &str) -> Result<Vec<String>> {
    // Git gives up on a silent server by itself; it has no limit for the whole.
    let done = process::run(
        Command::new("git")
            .args(["-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=20", "ls-remote", "--tags", "--refs"])
            .args([format!("https://github.com/{repo}"), filled(tag, "*")])
            .env("GIT_TERMINAL_PROMPT", "0"),
    )
    .map_err(|error| SourceError::new(format!("cannot start git: {error}")))?;
    if !done.worked() {
        return wrong(if done.err.contains("Could not resolve host") || done.err.contains("Failed to connect") {
            "cannot reach github.com; check your connection".into()
        } else {
            format!("cannot list the releases of {repo}")
        });
    }
    let tags = done.out.lines().map(|line| line.rsplit("refs/tags/").next().unwrap_or_default());
    Ok(tags.filter_map(|name| tag_version(name, tag, pattern)).collect())
}

/// The version in the name of a tag, if it is made like `tag`.
fn tag_version(name: &str, tag: &str, pattern: &str) -> Option<String> {
    let around = fancy_regex::escape(tag).replace(r"\{v\}", &format!("({pattern})"));
    let found = Regex::new(&format!(r"\A(?:{around})\z")).ok()?;
    captures(&found, name).map(|found| group(&found, 1).to_owned()).filter(|version| !version.is_empty())
}

/// The versions after the installed one, up to the latest, newest first.
pub fn versions_between(versions: &[String], installed: &str, latest: &str) -> Vec<String> {
    let mut found: Vec<String> = versions.iter().filter(|version| is_newer(version, installed) && !is_newer(version, latest)).cloned().collect();
    found.push(latest.into());
    found.sort();
    found.dedup();
    found.sort_by_key(|version| std::cmp::Reverse(version_key(version)));
    found
}

fn github_notes(repo: &str, tag: &str, version: &str) -> Result<Option<Notes>> {
    let release = match fetch_json(&format!("https://api.github.com/repos/{repo}/releases/tags/{}", filled(tag, version))) {
        Err(error) if error.status == Some(404) => return Ok(None), // tagged, but never released
        answer => answer?,
    };
    let text = js::text(&release, "body").replace("\r\n", "\n").trim().to_owned();
    if js::flag(&release, "prerelease", false) || text.is_empty() {
        return Ok(None);
    }
    Ok(Some(Notes { version: version.into(), date: crate::text::start(js::text(&release, "published_at"), 10).into(), text }))
}

// ── Apps ─────────────────────────────────────────────────────

const CLAUDE: &str = "https://downloads.claude.ai/claude-code-releases";
const CHATGPT: &str = "https://persistent.oaistatic.com/codex-app-prod/linux/deb";
const GALLERY: &str = "https://marketplace.visualstudio.com";

/// Where releases are published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Installed as nixpkgs has it, so a system update brings new versions.
    Nixpkgs,
    /// A file of a GitHub release.
    GitHub,
    /// Built from a project's source: of its releases, or of its newest commit
    /// where it has none or they are rare.
    Source,
    Npm,
    /// An extension of the Visual Studio Marketplace, as publisher.name.
    Vscode,
    /// Files that a web page links to, such as a Python package index.
    Page,
    /// Announced on GitHub, published with checksums on Anthropic's server.
    Claude,
    /// A Debian repository; its index holds the version and the checksum.
    ChatGpt,
}

impl Kind {
    fn named(name: &str) -> Option<Kind> {
        Some(match name {
            "nixpkgs" => Kind::Nixpkgs,
            "github" => Kind::GitHub,
            "source" => Kind::Source,
            "npm" => Kind::Npm,
            "vscode" => Kind::Vscode,
            "page" => Kind::Page,
            "claude-code" => Kind::Claude,
            "chatgpt" => Kind::ChatGpt,
            _ => return None,
        })
    }

    /// What a definition may say besides what all apps have.
    fn fields(self) -> &'static [&'static str] {
        match self {
            Kind::Nixpkgs => &["attribute"],
            Kind::GitHub | Kind::Claude => &["repo", "asset", "tag", "listTags", "pattern", "allNotes"],
            Kind::Source => &["repo", "asset", "tag", "listTags", "pattern", "allNotes", "follow"],
            Kind::Npm => &["repo", "tag"],
            Kind::Vscode => &["extension"],
            Kind::Page => &["page", "asset", "pattern"],
            Kind::ChatGpt => &[],
        }
    }
}

/// One app. Two are the same when their ids are; everything else can change
/// while the program runs.
#[derive(Debug, Clone)]
pub struct App {
    /// Key in the versions file.
    pub id: String,
    pub name: String,
    pub summary: String,
    /// The versions file its pin is in.
    pub file: &'static str,
    /// One of CATEGORIES.
    pub category: String,
    /// Icon theme name.
    pub icon: Option<String>,
    /// Nix pname, when it differs from the id.
    package: Option<String>,
    pub aliases: Vec<String>,
    /// Pinned for the flake's package outputs, but not installed here.
    pub hidden: bool,
    /// From the added-apps folder.
    pub added: bool,
    /// Other files of the tagged source that the package needs: {pin field: path}.
    pub extra: Vec<(String, String)>,
    /// Installed by the configuration itself, perhaps inside another package,
    /// so the names in the system need not show it.
    pub indirect: bool,
    /// Takes effect with a restart.
    pub kernel_module: bool,
    pub gui: bool,
    /// It runs in a sandbox, with permissions to manage.
    pub confined: bool,
    /// fix.rs can start it and read about it.
    pub fixable: bool,
    /// Its whole app.json.
    pub info: Value,

    pub kind: Kind,
    pub repo: String,
    /// `{v}` is the version.
    asset: String,
    tag: String,
    /// Repositories that release several products need their tags listed.
    list_tags: bool,
    pattern: String,
    /// Off where nightly builds are tagged like releases.
    pub all_notes: bool,
    commits: bool,
    extension: String,
    /// Ends with a slash.
    page: String,
    pub attribute: String,
}

impl PartialEq for App {
    fn eq(&self, other: &App) -> bool {
        self.id == other.id
    }
}

impl Eq for App {}

impl App {
    pub fn pname(&self) -> &str {
        self.package.as_deref().filter(|name| !name.is_empty()).unwrap_or(&self.id)
    }

    /// Its version comes with the system.
    pub fn unpinned(&self) -> bool {
        self.kind == Kind::Nixpkgs
    }

    /// The newest version there is.
    pub fn latest(&self) -> Result<String> {
        match self.kind {
            Kind::Nixpkgs => wrong(format!("{} has no releases of its own", self.name)),
            Kind::Source if self.commits => Ok(self.newest_commits()?.remove(0).0),
            Kind::GitHub | Kind::Source | Kind::Claude if self.list_tags => {
                let versions = list_versions(&self.repo, &self.tag, &self.pattern)?;
                newest(versions.iter().map(String::as_str)).map(str::to_owned).ok_or_else(|| SourceError::new(format!("{} has no matching release", self.repo)))
            }
            Kind::GitHub | Kind::Source | Kind::Claude => self.latest_release(),
            Kind::Npm => Ok(js::text(&self.npm_package("latest")?, "version").to_owned()),
            Kind::Vscode => self.latest_extension(),
            Kind::Page => {
                let files = self.page_files()?;
                newest(files.iter().map(|(version, _)| version.as_str())).map(str::to_owned).ok_or_else(|| SourceError::new(format!("{} has no matching file", self.page)))
            }
            Kind::ChatGpt => Ok(self.debian_package()?["Version"].clone()),
        }
    }

    /// What a version is pinned with, and what has to be downloaded for it.
    pub fn resolve(&self, version: &str) -> Result<Release> {
        let pinned = |hash: &str, extra: Vec<(String, Value)>, downloads| {
            let mut pin = Map::from_iter([("version".to_owned(), json!(version)), ("hash".to_owned(), json!(hash))]);
            pin.extend(extra);
            Release { pin: Value::Object(pin), downloads }
        };
        let tag = filled(&self.tag, version);
        match self.kind {
            Kind::Nixpkgs => wrong(format!("{} has no releases of its own", self.name)),
            Kind::GitHub => {
                let download = self.release_file(version)?;
                Ok(pinned(&download.hash.clone(), self.extra_pins(&tag)?, vec![download]))
            }
            Kind::Source => {
                let (mut pin, at) = (Map::from_iter([("version".to_owned(), json!(version))]), if self.commits { self.commit(version)? } else { tag });
                if self.commits {
                    pin.insert("rev".into(), json!(at));
                }
                pin.insert("hash".into(), json!(prefetch_hash(&self.source_url(&at), true)?));
                pin.extend(self.extra_pins(&at)?);
                Ok(Release { pin: Value::Object(pin), downloads: Vec::new() })
            }
            Kind::Claude => {
                let manifest = fetch_json(&format!("{CLAUDE}/{version}/manifest.zst.json"))?;
                if js::text(&manifest, "version") != version {
                    return wrong("the Claude release and its official manifest disagree");
                }
                let platform = &manifest["platforms"]["linux-x64"];
                let checksum = js::text(platform, "checksum");
                let download = Download { url: self.url(version)?, hash: sri(checksum)?, size: platform["size"].as_u64() };
                Ok(Release { pin: json!({"version": version, "sha256": checksum}), downloads: vec![download] })
            }
            Kind::ChatGpt => {
                let package = self.debian_package()?;
                if package["Version"] != version {
                    return wrong("ChatGPT was updated again during the check; try again");
                }
                let size = package.get("Size").and_then(|size| size.parse().ok()).filter(|size| *size > 0);
                let hash = sri(package.get("SHA256").map_or("", String::as_str))?;
                Ok(pinned(&hash, Vec::new(), vec![Download { url: self.url(version)?, hash: hash.clone(), size }]))
            }
            Kind::Npm => {
                let package = self.npm_package(version)?;
                let integrity = js::text(&package["dist"], "integrity");
                if !is(regex!(r"\Asha512-[A-Za-z0-9+/]{86}==\z"), integrity) {
                    return wrong("the npm release has no valid checksum");
                }
                let download = Download { url: self.url(version)?, hash: integrity.into(), size: None };
                Ok(pinned(integrity, self.extra_pins(&tag)?, vec![download]))
            }
            Kind::Vscode => Ok(pinned(&prefetch_hash(&self.url(version)?, false)?, Vec::new(), Vec::new())),
            Kind::Page => {
                let (digest, url) = (self.page_files()?.into_iter().rfind(|(other, _)| other == version).and_then(|(_, digest)| digest), self.url(version)?);
                let hash = match digest {
                    Some(digest) => sri(&digest)?,
                    None => prefetch_hash(&url, false)?,
                };
                Ok(pinned(&hash, Vec::new(), vec![Download { url, hash: hash.clone(), size: None }]))
            }
        }
    }

    /// The address of a version's file.
    pub fn url(&self, version: &str) -> Result<String> {
        Ok(match self.kind {
            Kind::Nixpkgs => return wrong(format!("{} has no releases of its own", self.name)),
            Kind::GitHub => format!("https://github.com/{}/releases/download/{}/{}", self.repo, filled(&self.tag, version), filled(&self.asset, version)),
            Kind::Source => self.source_url(&if self.commits { self.commit(version)? } else { filled(&self.tag, version) }),
            Kind::Claude => format!("{CLAUDE}/{version}/linux-x64/claude.zst"),
            Kind::ChatGpt => format!("{CHATGPT}/pool/main/c/chatgpt/chatgpt_{version}_amd64.deb"),
            Kind::Npm => format!("https://registry.npmjs.org/{0}/-/{0}-{version}.tgz", self.id),
            Kind::Vscode => {
                let (publisher, name) = self.extension.split_once('.').unwrap_or((&self.extension, ""));
                format!("{GALLERY}/_apis/public/gallery/publishers/{publisher}/vsextensions/{name}/{version}/vspackage")
            }
            Kind::Page => self.page.clone() + &filled(&self.asset, version),
        })
    }

    /// The web page about a release.
    pub fn notes(&self, version: &str) -> String {
        match self.kind {
            Kind::Nixpkgs => format!("https://search.nixos.org/packages?channel=unstable&show={0}&query={0}", self.attribute),
            Kind::Source if self.commits => format!("https://github.com/{}/commits", self.repo),
            Kind::GitHub | Kind::Source | Kind::Claude => format!("https://github.com/{}/releases/tag/{}", self.repo, filled(&self.tag, version)),
            Kind::Npm => format!("https://www.npmjs.com/package/{}/v/{version}", self.id),
            Kind::Vscode => format!("{GALLERY}/items/{}/changelog", self.extension),
            Kind::Page => self.page.clone(),
            Kind::ChatGpt => "https://chatgpt.com/download".into(),
        }
    }

    /// Versions worth showing notes for, newest first.
    pub fn releases_between(&self, installed: &str, latest: &str) -> Result<Vec<String>> {
        let pattern = match self.kind {
            Kind::GitHub | Kind::Source | Kind::Claude if self.all_notes && !self.commits => &self.pattern,
            Kind::Npm if !self.repo.is_empty() => VERSIONS,
            _ => return Ok(vec![latest.into()]),
        };
        if installed == latest {
            return Ok(vec![latest.into()]);
        }
        Ok(versions_between(&list_versions(&self.repo, &self.tag, pattern)?, installed, latest))
    }

    /// The Notes of one release, or None when it has none.
    pub fn fetch_notes(&self, version: &str) -> Result<Option<Notes>> {
        match self.kind {
            Kind::GitHub | Kind::Source | Kind::Claude if !self.commits => github_notes(&self.repo, &self.tag, version),
            Kind::Npm if !self.repo.is_empty() => github_notes(&self.repo, &self.tag, version),
            _ => Ok(None),
        }
    }

    /// `at`: the tag or commit.
    fn extra_pins(&self, at: &str) -> Result<Vec<(String, Value)>> {
        let pin = |(name, path): &(String, String)| Ok((name.clone(), json!(prefetch_hash(&format!("https://raw.githubusercontent.com/{}/{at}/{path}", self.repo), false)?)));
        self.extra.iter().map(pin).collect()
    }

    fn latest_release(&self) -> Result<String> {
        // The web redirect, unlike the API, has no hourly limit.
        let url = format!("https://github.com/{}/releases/latest", self.repo);
        let location = http::patiently(|| http::redirect(&url)).map_err(|fault| match fault {
            Fault::Status(code) => SourceError { message: format!("{url} answered {code}"), status: Some(code) },
            Fault::Broken(_) => SourceError::new("cannot reach github.com; check your connection"),
        })?;
        let name = location.unwrap_or_default().rsplit('/').next().unwrap_or_default().to_owned();
        self.version_of(&name).ok_or_else(|| SourceError::new(format!("{}'s latest release has an unexpected name", self.repo)))
    }

    fn version_of(&self, tag: &str) -> Option<String> {
        tag_version(tag, &self.tag, &self.pattern)
    }

    fn release_file(&self, version: &str) -> Result<Download> {
        let name = filled(&self.asset, version);
        let release = fetch_json(&format!("https://api.github.com/repos/{}/releases/tags/{}", self.repo, filled(&self.tag, version)))?;
        let Some(asset) = release["assets"].as_array().into_iter().flatten().find(|asset| js::text(asset, "name") == name) else {
            return wrong(format!("release {version} has no {name} yet"));
        };
        let url = self.url(version)?;
        let hash = match js::text(asset, "digest").strip_prefix("sha256:") {
            Some(digest) => sri(digest)?,
            None => prefetch_hash(&url, false)?,
        };
        Ok(Download { url, hash, size: asset["size"].as_u64() })
    }

    fn source_url(&self, at: &str) -> String {
        let name = if self.commits { at.to_owned() } else { format!("refs/tags/{at}") };
        format!("https://github.com/{}/archive/{name}.tar.gz", self.repo)
    }

    /// [(version, commit)], newest first. The feed, unlike the API, has no
    /// hourly limit. The time of day tells commits of one day apart.
    fn newest_commits(&self) -> Result<Vec<(String, String)>> {
        read_commits(&self.repo, &String::from_utf8_lossy(&fetch(&format!("https://github.com/{}/commits.atom", self.repo))?))
    }

    fn commit(&self, version: &str) -> Result<String> {
        let found = self.newest_commits()?.into_iter().find(|(other, _)| other == version);
        found.map(|(_, commit)| commit).ok_or_else(|| SourceError::new(format!("{} changed during the check; try again", self.repo)))
    }

    fn npm_package(&self, version: &str) -> Result<Value> {
        let url = format!("https://registry.npmjs.org/{}/{version}", self.id);
        let package = fetch_json(&url)?;
        if js::text(&package, "version").is_empty() { wrong(format!("{url} names no version")) } else { Ok(package) }
    }

    fn debian_package(&self) -> Result<BTreeMap<String, String>> {
        use std::io::Read;
        let (packed, mut index) = (fetch(&format!("{CHATGPT}/dists/stable/main/binary-amd64/Packages.gz"))?, String::new());
        let bad = || SourceError::new("missing or invalid ChatGPT package metadata");
        flate2::read::MultiGzDecoder::new(&packed[..]).read_to_string(&mut index).map_err(|_| bad())?;
        let stanzas = index
            .split("\n\n")
            .map(|stanza| every(regex!(r"(?m)^([\w-]+): (.*)$"), stanza).map(|field| (group(&field, 1).to_owned(), group(&field, 2).to_owned())).collect::<BTreeMap<_, _>>());
        let found = stanzas.filter(|fields| fields.get("Package").is_some_and(|name| name == "chatgpt")).last().ok_or_else(bad)?;
        let version = found.get("Version").ok_or_else(bad)?;
        if found.get("Filename") != Some(&format!("pool/main/c/chatgpt/chatgpt_{version}_amd64.deb")) {
            return Err(bad());
        }
        Ok(found)
    }

    fn latest_extension(&self) -> Result<String> {
        // Versions, with their properties.
        let asked = json!({"filters": [{"criteria": [{"filterType": 7, "value": self.extension}]}], "flags": 1 | 16});
        let url = format!("{GALLERY}/_apis/public/gallery/extensionquery");
        let headers = vec![("Accept".into(), "application/json;api-version=3.0-preview.1".into()), ("Content-Type".into(), "application/json".into())];
        self.newest_extension(&parsed(&url, &fetch_with(&url, headers, Some(asked.to_string().as_bytes()))?)?)
    }

    fn newest_extension(&self, answer: &Value) -> Result<String> {
        fn list<'a>(value: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> {
            value[name].as_array().into_iter().flatten()
        }
        let early = |version: &Value| list(version, "properties").any(|entry| js::text(entry, "key").ends_with(".PreRelease") && js::text(entry, "value") == "true");
        let versions = list(answer, "results").flat_map(|result| list(result, "extensions")).flat_map(|extension| list(extension, "versions"));
        let here = versions.filter(|version| matches!(version["targetPlatform"].as_str(), None | Some("linux-x64")) && !early(version));
        newest(here.map(|version| js::text(version, "version"))).map(str::to_owned).ok_or_else(|| SourceError::new(format!("the marketplace has no {} for Linux", self.extension)))
    }

    /// [(version, SHA-256 (hex) or None)]
    fn page_files(&self) -> Result<Vec<(String, Option<String>)>> {
        self.linked_files(&String::from_utf8_lossy(&fetch(&self.page)?))
    }

    fn linked_files(&self, page: &str) -> Result<Vec<(String, Option<String>)>> {
        let name = fancy_regex::escape(&self.asset).replace(r"\{v\}", &format!("(?<version>{})", self.pattern));
        let wanted = Regex::new(&format!(r"\A(?:[^#]*/)?{name}(?:#sha256=(?<digest>[0-9a-f]{{64}}))?\z"))
            .map_err(|error| SourceError::new(format!("the pattern of {} is wrong: {error}", self.name)))?;
        let links = every(regex!(r#"href=["']([^"']+)["']"#), page);
        let files = links.filter_map(|link| {
            let found = captures(&wanted, group(&link, 1))?;
            Some((found.name("version")?.as_str().to_owned(), found.name("digest").map(|digest| digest.as_str().to_owned())))
        });
        Ok(files.collect())
    }
}

fn read_commits(repo: &str, feed: &str) -> Result<Vec<(String, String)>> {
    let mut versions: Vec<(String, String)> = Vec::new();
    for found in every(regex!(r"(?s)Grit::Commit/([0-9a-f]{40})</id>.*?<updated>(\d{4}-\d\d-\d\d)T(\d\d):(\d\d)[^<]*Z</updated>"), feed) {
        let version = format!("0-unstable-{}.{}{}", group(&found, 2), group(&found, 3), group(&found, 4));
        if !versions.iter().any(|(other, _)| *other == version) {
            versions.push((version, group(&found, 1).to_owned()));
        }
    }
    if versions.is_empty() { wrong(format!("{repo} lists no commits")) } else { Ok(versions) }
}

// ── Definitions ──────────────────────────────────────────────

/// What an app.json may say about its releases, as in the module's `apps`.
const RELEASE: [&str; 12] = ["type", "attribute", "repo", "follow", "extension", "page", "tag", "asset", "pattern", "listTags", "allNotes", "extraFiles"];
const COMMON: [&str; 11] = ["id", "type", "pins", "name", "summary", "category", "icon", "package", "aliases", "hidden", "extraFiles"];

/// The app that an entry of the module's `apps` option describes.
pub fn define(info: &Value) -> Result<App> {
    let id = js::text(info, "id");
    let bad = |reason: String| SourceError::new(format!("the definition of {} is wrong: {reason}", if id.is_empty() { "an app" } else { id }));
    let given = info.as_object().ok_or_else(|| bad("it is no object".into()))?;
    let type_name = given.get("type").and_then(Value::as_str).unwrap_or("github");
    let kind = Kind::named(type_name).ok_or_else(|| bad(format!("unknown type '{type_name}'")))?;
    for (name, value) in given {
        if !value.is_null() && !COMMON.contains(&name.as_str()) && !kind.fields().contains(&name.as_str()) {
            return Err(bad(format!("'{name}' means nothing for the type {type_name}")));
        }
    }
    for name in ["id", "name", "summary"] {
        if !given.get(name).is_some_and(Value::is_string) {
            return Err(bad(format!("'{name}' is missing")));
        }
    }
    let text = |name: &str| given.get(name).and_then(Value::as_str).map(str::to_owned);
    let category = text("category").filter(|category| CATEGORIES.contains(&category.as_str())).unwrap_or_else(|| "Other".into());
    let extra = given.get("extraFiles").and_then(Value::as_object).into_iter().flatten();
    Ok(App {
        id: id.into(),
        name: text("name").unwrap_or_default(),
        summary: text("summary").unwrap_or_default(),
        file: if js::text(info, "pins") == "local" { local() } else { shared() },
        category,
        icon: text("icon"),
        package: text("package"),
        aliases: js::texts(info, "aliases"),
        hidden: js::flag(info, "hidden", false),
        added: false,
        extra: extra.filter_map(|(name, path)| Some((name.clone(), path.as_str()?.to_owned()))).collect(),
        indirect: false,
        kernel_module: false,
        gui: false,
        confined: false,
        fixable: false,
        info: Value::Null,
        kind,
        repo: text("repo").unwrap_or_default(),
        asset: text("asset").unwrap_or_default(),
        tag: text("tag").unwrap_or_else(|| "v{v}".into()),
        list_tags: js::flag(info, "listTags", false),
        pattern: text("pattern").unwrap_or_else(|| VERSIONS.into()),
        all_notes: js::flag(info, "allNotes", true),
        commits: js::text(info, "follow") == "commits",
        extension: text("extension").unwrap_or_default(),
        page: text("page").unwrap_or_default(),
        attribute: text("attribute").filter(|name| !name.is_empty()).unwrap_or_else(|| id.into()),
    })
}

/// The app that an added-apps/<id>/app.json describes.
pub fn added_app(id: &str, info: &Value) -> Result<App> {
    for name in ["name", "summary", "icon", "command"] {
        if !info.get(name).is_some_and(Value::is_string) {
            return wrong(format!("the definition of {id} is wrong: '{name}' is missing"));
        }
    }
    let command = js::text(info, "command");
    let mut given: Map<String, Value> = RELEASE.iter().filter_map(|name| Some(((*name).to_owned(), info.get(*name)?.clone()))).collect();
    for name in ["name", "summary", "icon", "category"] {
        given.insert(name.into(), info.get(name).cloned().unwrap_or_default());
    }
    given.insert("id".into(), json!(id));
    given.insert("pins".into(), json!("local"));
    let mut app = define(&Value::Object(given))?;
    app.icon = app.icon.filter(|icon| !icon.is_empty());
    app.aliases = Some(command.to_owned()).filter(|command| !command.is_empty()).into_iter().chain(js::texts(info, "aliases")).collect();
    app.added = true;
    app.indirect = !js::flag(info, "install", true);
    app.kernel_module = js::flag(info, "kernelModule", false);
    // Themes and libraries have no command.
    app.fixable = !command.is_empty() && !app.repo.is_empty();
    app.gui = js::text(info, "kind") == "gui";
    app.confined = app.gui && js::flag(info, "sandbox", true);
    app.info = info.clone();
    Ok(app)
}

fn configured() -> Vec<Arc<App>> {
    let define = |info| match define(info) {
        Ok(app) => Arc::new(app),
        Err(error) => {
            eprintln!("nixbox: {error}");
            std::process::exit(1)
        }
    };
    SETTINGS.apps.iter().map(define).collect()
}

static APPS: LazyLock<RwLock<Vec<Arc<App>>>> = LazyLock::new(|| RwLock::new(configured()));

/// Every app that is known now.
pub fn apps() -> Vec<Arc<App>> {
    APPS.read().unwrap_or_else(|broken| broken.into_inner()).clone()
}

/// The apps of a checkout's added-apps folder.
fn found_in(repo: &Path) -> Vec<App> {
    let Ok(folders) = std::fs::read_dir(repo.join(added_folder())) else { return Vec::new() };
    let mut folders: Vec<_> = folders.filter_map(|entry| Some(entry.ok()?.path())).collect();
    folders.sort();
    // Nix reports what is wrong with one that cannot be read.
    let read = |folder: &std::path::PathBuf| added_app(folder.file_name()?.to_str()?, &serde_json::from_str(&std::fs::read_to_string(folder.join("app.json")).ok()?).ok()?).ok();
    folders.iter().filter_map(read).collect()
}

/// Bring the known apps in line with the added-apps folder of a checkout.
pub fn register(repo: &Path) {
    let mut found = found_in(repo);
    let mut apps = APPS.write().unwrap_or_else(|broken| broken.into_inner());
    apps.retain(|app| !app.added || found.contains(app));
    for app in apps.iter_mut().filter(|app| app.added) {
        if let Some(place) = found.iter().position(|other| other == app.as_ref()) {
            *app = Arc::new(found.remove(place));
        }
    }
    let new: Vec<_> = found.into_iter().filter(|app| !apps.iter().any(|known| known.as_ref() == app)).map(Arc::new).collect();
    apps.extend(new);
}

/// The app with this id, name or other name.
pub fn find(name: &str) -> Option<Arc<App>> {
    let wanted = name.to_lowercase();
    apps().into_iter().find(|app| app.id == wanted || app.name.to_lowercase() == wanted || app.aliases.contains(&wanted))
}

/// The app with exactly this id, as it is now.
pub fn by_id(id: &str) -> Option<Arc<App>> {
    apps().into_iter().find(|app| app.id == id)
}

#[cfg(test)]
pub mod tests {
    use std::cell::RefCell;

    use super::*;

    thread_local! {
        /// Stands in for downloads of `nix store prefetch-file`.
        static PREFETCH: RefCell<Option<fn(&str, bool) -> String>> = const { RefCell::new(None) };
    }

    pub fn prefetched(url: &str, unpack: bool) -> Option<Result<String>> {
        PREFETCH.with_borrow(|answer| answer.map(|answer| Ok(answer(url, unpack))))
    }

    /// Tests that add apps to the known ones take turns.
    pub fn alone() -> impl Drop {
        static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        struct Turn(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);
        impl Drop for Turn {
            fn drop(&mut self) {
                register(Path::new("/nonexistent"));
            }
        }
        Turn(TURN.lock().unwrap_or_else(|broken| broken.into_inner()))
    }

    fn tool(more: Value) -> App {
        let mut info = json!({"id": "tool", "name": "Tool", "summary": ""});
        info.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        define(&info).unwrap()
    }

    #[test]
    fn versions() {
        assert!(is_newer("1.100.2", "1.99.9") && is_newer("123456789012345678901234567890", "9"));
        assert!(!is_newer("0.1.4", "0.9.1") && !is_newer("1.0", "1.0") && !is_newer("1.01", "1.1"));
        let versions = ["1.9", "1.10", "1.11", "1.12"].map(str::to_owned);
        assert_eq!(versions_between(&versions, "1.9", "1.11"), ["1.11", "1.10"]);
    }

    #[test]
    fn tags() {
        let happier = find("happier").unwrap();
        assert_eq!(happier.version_of("cli-v0.2.28").as_deref(), Some("0.2.28"));
        assert_eq!(happier.version_of("cli-v0.2.28-dev.12"), None);
        assert_eq!(find("sklauncher").unwrap().version_of("v5.0.1"), None);
    }

    #[test]
    fn checksum_is_required() {
        assert!(sri("").is_err() && sri("xyz").is_err());
        assert_eq!(sri(&"0".repeat(64)).unwrap(), format!("sha256-{}=", "A".repeat(43)));
    }

    #[test]
    fn source() {
        PREFETCH.set(Some(|url, unpack| format!("{url} {unpack}")));
        let app = tool(json!({"type": "source", "repo": "o/tool", "extraFiles": {"logo": "a.png"}}));
        assert_eq!(
            app.resolve("1.2").unwrap().pin,
            json!({"version": "1.2", "hash": "https://github.com/o/tool/archive/refs/tags/v1.2.tar.gz true", "logo": "https://raw.githubusercontent.com/o/tool/v1.2/a.png false"})
        );
    }

    #[test]
    fn newest_commit() {
        let entry = |letter: &str, time: &str| format!("<entry><id>tag:github.com,2008:Grit::Commit/{}</id>\n<title>x</title><updated>{time}</updated></entry>", letter.repeat(40));
        let feed = format!("<updated>2030-01-01T00:00:00Z</updated>{}{}", entry("b", "2026-02-03T14:05:06Z"), entry("a", "2026-02-03T09:00:00Z"));
        let found = read_commits("o/tool", &feed).unwrap();
        assert_eq!(found, [("0-unstable-2026-02-03.1405".into(), "b".repeat(40)), ("0-unstable-2026-02-03.0900".into(), "a".repeat(40))]);
        assert!(is_newer(&found[0].0, &found[1].0));
        assert!(read_commits("o/tool", "<html>").is_err());
        let app = tool(json!({"type": "source", "repo": "o/tool", "follow": "commits"}));
        assert_eq!((app.source_url("abc"), app.notes("x")), ("https://github.com/o/tool/archive/abc.tar.gz".into(), "https://github.com/o/tool/commits".into()));
    }

    #[test]
    fn editor_extension() {
        let app = tool(json!({"type": "vscode", "extension": "me.tool"}));
        let versions = json!([{"version": "3.0", "properties": [{"key": "Microsoft.VisualStudio.Code.PreRelease", "value": "true"}]},
            {"version": "2.1", "targetPlatform": "win32-x64"}, {"version": "2.0", "targetPlatform": "linux-x64"}, {"version": "1.0"}]);
        assert_eq!(app.newest_extension(&json!({"results": [{"extensions": [{"versions": versions}]}]})).unwrap(), "2.0");
        assert!(app.newest_extension(&json!({"results": [{"extensions": []}]})).is_err());
    }

    #[test]
    fn web_page() {
        let app = tool(json!({"type": "page", "page": "https://example.org/x/", "asset": "tool-{v}.whl"}));
        let page = format!("<a href=\"tool-1.9.whl#sha256={}\">1</a><a href=\"/x/tool-1.10.whl#sha256={}\">2</a><a href=\"tool-2.0.tar.gz\">3</a>", "0".repeat(64), "1".repeat(64));
        let files = app.linked_files(&page).unwrap();
        assert_eq!(files, [("1.9".into(), Some("0".repeat(64))), ("1.10".into(), Some("1".repeat(64)))]);
        assert_eq!(newest(files.iter().map(|(version, _)| version.as_str())), Some("1.10"));
        assert_eq!(app.url("1.10").unwrap(), "https://example.org/x/tool-1.10.whl");
    }

    #[test]
    fn names() {
        assert_eq!(find("Brave").unwrap().id, "brave-origin");
        assert!(find("blender").is_none());
    }

    #[test]
    fn a_wrong_definition_is_named() {
        for more in [json!({"speed": 1}), json!({"type": "npm", "asset": "x"}), json!({"type": "ftp"}), json!({"name": null})] {
            let mut info = json!({"id": "tool", "name": "Tool", "summary": ""});
            info.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            assert!(define(&info).unwrap_err().message.contains("tool"), "{more}");
        }
        assert_eq!((tool(json!({"pins": "local"})).file, tool(json!({})).file), (local(), shared()));
    }

    #[test]
    fn added_apps_from_elsewhere() {
        let added = |more: Value| {
            let mut info = json!({"name": "Tool", "summary": "s", "command": "tool", "icon": "", "configDir": "", "dataDirs": []});
            info.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            added_app("tool", &info).unwrap()
        };
        let app = added(json!({"type": "npm", "aliases": ["t"]}));
        assert_eq!(
            (app.url("2").unwrap().as_str(), app.file, app.added, app.aliases),
            ("https://registry.npmjs.org/tool/-/tool-2.tgz", local(), true, vec!["tool".into(), "t".into()])
        );
        let app = added(json!({"repo": "o/tool", "asset": "tool-{v}", "extraFiles": {"icon": "a.png"}, "allNotes": false}));
        assert_eq!(
            (app.url("2").unwrap().as_str(), app.extra, app.all_notes),
            ("https://github.com/o/tool/releases/download/v2/tool-2", vec![("icon".into(), "a.png".into())], false)
        );
        assert!(app.fixable);
        let app = added(json!({"command": "", "type": "source", "repo": "o/tool", "install": false, "kernelModule": true}));
        assert_eq!((app.aliases.len(), app.fixable, app.indirect, app.kernel_module), (0, false, true, true));
    }
}
