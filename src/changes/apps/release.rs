//! Finding the release of a GitHub project, and the file of it to install.

use std::cmp::Reverse;

use fancy_regex::Regex;
use serde_json::Value;

use crate::utils::platform::{AARCH64, SYSTEM};
use crate::utils::{Error, Result, find, http, is_match, json as js, process, regex};

const API: &str = "https://api.github.com/repos";

const NO_PROJECT: &str =
    "That is not a link to a GitHub project. It looks like https://github.com/owner/project";

/// A release and the file of it to install.
#[derive(Debug, Clone, Default)]
pub struct FoundRelease {
    /// owner/project
    pub repo: String,
    pub version: String,
    /// With {v} for the version, like `asset`.
    pub tag: String,
    /// The file for this computer.
    pub asset: String,
    pub pattern: String,
    pub list_tags: bool,
    /// GitHub's description of the repository.
    pub about: Value,
    pub readme: String,
}

impl FoundRelease {
    /// The project's name without its owner.
    pub fn project(&self) -> &str {
        self.repo.split_once('/').map_or("", |(_, name)| name)
    }
}

/// owner/project, and the release file named in the link.
fn parse_link(link: &str) -> Result<(String, Option<String>)> {
    let invalid = || Error::new(NO_PROJECT);
    let text = link.trim();
    let text = if is_match(regex!(r"\A[\w.-]+/[\w.-]+\z"), text) {
        format!("https://github.com/{text}")
    } else if text.contains("://") {
        text.into()
    } else {
        format!("https://{text}")
    };
    let (scheme, rest) = text.split_once("://").ok_or_else(invalid)?;
    let address = rest.split(['?', '#']).next().unwrap_or_default();
    let (host, path) = address.split_once('/').ok_or_else(invalid)?;
    let host = host.to_lowercase();
    let parts: Vec<String> = path
        .split('/')
        .filter(|part| !part.is_empty())
        .map(http::decode)
        .collect();
    let [owner, name, rest @ ..] = parts.as_slice() else {
        return Err(invalid());
    };
    let name = name.strip_suffix(".git").unwrap_or(name);
    let reserved = ["features", "topics", "orgs", "settings", "marketplace"];
    if !["http", "https"].contains(&scheme)
        || !["github.com", "www.github.com"].contains(&host.as_str())
        || !is_match(regex!(r"\A[A-Za-z0-9-]+\z"), owner)
        || !is_match(regex!(r"\A[A-Za-z0-9._-]+\z"), name)
        || reserved.contains(&owner.as_str())
    {
        return Err(invalid());
    }
    let file = match rest {
        [releases, download, _, .., file] if releases == "releases" && download == "download" => {
            Some(file.clone())
        }
        _ => None,
    };
    Ok((format!("{owner}/{name}"), file))
}

fn is_safe_name(name: &str) -> bool {
    is_match(regex!(r"\A[A-Za-z0-9._+~@-]+\z"), name)
}

/// How suitable a release file is; None for one that `system` cannot use.
fn rate(name: &str, system: &str) -> Option<u32> {
    let arm = system == AARCH64;
    let other_processors = if arm {
        regex!(r"(?i)x86|amd64|x64|linux64|armv?[5-7](?!4)|armhf|arm32|armel|arm[-_.]?eabi|gnueabi")
    } else {
        regex!(r"(?i)arm|aarch")
    };
    let other_systems = regex!(
        r"(?i)i[3-6]86|x86[-_.]32|32[-_]?bit|riscv|ppc|powerpc|s390|mips|loong|sparc|darwin|mac|osx|apple|ios|android|freebsd|openbsd|netbsd|(?<!dar)win(dows|32|64)?(?![a-z])|wasm|\.exe|\.msi|\.dmg|\.pkg|\.apk|\.rpm|\.snap|\.flatpak|\.jar"
    );
    let no_programs = regex!(
        r"(?i)\.(sha\d*|sha\d*sums?|md5|sig|asc|minisig|pem|sbom|json|jsonl|txt|ya?ml|zsync|blockmap|deps|patch|whl|crx|xpi|vsix)$|checksum|sha256sum|(^|[-_.])(src|source|dbg|debug|dbgsym|symbols|headers|docs?|completions|manpages?)([-_.]|$)"
    );
    if !is_safe_name(name)
        || is_match(other_processors, name)
        || is_match(other_systems, &name.replace("x86_64", "x64"))
        || is_match(no_programs, name)
    {
        return None;
    }
    let lower = name.to_lowercase();
    let linux = ["linux", "ubuntu", "debian"]
        .iter()
        .any(|word| lower.contains(word))
        || lower.ends_with(".deb")
        || lower.ends_with(".appimage");
    if !linux {
        return None;
    }
    let kind = if lower.ends_with(".deb") {
        10
    } else if is_match(
        regex!(r"\.(?:tar(?:\.(?:gz|xz|bz2|zst))?|tgz|txz|tbz2?)$"),
        &lower,
    ) {
        // A static program needs nothing from the system.
        if lower.contains("musl") || lower.contains("static") {
            9
        } else {
            8
        }
    } else if lower.ends_with(".zip") {
        6
    } else if lower.ends_with(".appimage") {
        4
    } else if is_match(regex!(r"\.(gz|xz|bz2|zst|7z)$"), &lower) {
        return None;
    } else {
        2 // the bare program
    };
    if arm {
        // One that names no processor is for x86_64.
        return is_match(regex!(r"aarch64|arm64|armv8"), &lower).then_some(kind);
    }
    let x64 = is_match(regex!(r"x86[-_.]64|amd64|x64|64[-_]?bit|linux64"), &lower);
    Some(if x64 { kind + 20 } else { kind })
}

fn choose_asset<'a>(names: impl IntoIterator<Item = &'a str>, system: &str) -> Option<&'a str> {
    names
        .into_iter()
        .filter_map(|name| Some((rate(name, system)?, Reverse(name.len()), name)))
        .max()
        .map(|(_, _, name)| name)
}

struct Template {
    version: String,
    /// With {v} for the version, like `asset`.
    tag: String,
    asset: String,
    pattern: &'static str,
}

fn find_template(tag: &str, asset: &str) -> Result<Template> {
    let numbers = [
        (
            r"\d+(?:\.\d+)+",
            regex!(r"(?<![\d.])\d+(?:\.\d+)+(?![\d.])"),
        ),
        (r"\d+", regex!(r"(?<![\d.])\d+(?![\d.])")),
    ];
    for (pattern, regex) in numbers {
        let Some(found) = find(regex, tag) else {
            continue;
        };
        let version = found.as_str();
        let own = format!(r"(?<!\d){}(?!\d)", fancy_regex::escape(version));
        let own = Regex::new(&own).map_err(|error| Error::new(error.to_string()))?;
        return Ok(Template {
            version: version.into(),
            tag: format!("{}{{v}}{}", &tag[..found.start()], &tag[found.end()..]),
            asset: own.replace_all(asset, "{v}").into_owned(),
            pattern,
        });
    }
    Err(Error::new(format!(
        "The release is called \"{tag}\", which has no version number, so updates could not be found"
    )))
}

fn list<'a>(value: &'a Value, name: &str) -> Vec<&'a str> {
    let items = value[name].as_array().into_iter().flatten();
    items.map(|item| js::text(item, "name")).collect()
}

pub fn fetch_readme(repo: &str) -> String {
    let url = format!("https://raw.githubusercontent.com/{repo}/HEAD/README.md");
    http::get(&url).map_or(String::new(), process::lossy)
}

pub fn fetch_about(repo: &str) -> Result<Value> {
    http::get_json(&format!("{API}/{repo}"))
}

pub fn find_release(link: &str) -> Result<FoundRelease> {
    let (repo, wanted) = parse_link(link)?;
    let missing = |error: Error| match error.status() {
        Some(404) => Error::new(format!("There is no public GitHub project {repo}")),
        _ => error,
    };
    let about = fetch_about(&repo).map_err(missing)?;
    let full = Some(js::text(&about, "full_name")).filter(|name| !name.is_empty());
    let repo = full.unwrap_or(&repo).to_owned();
    let releases = http::get_json(&format!("{API}/{repo}/releases?per_page=40"))?;
    let mut releases: Vec<&Value> = releases
        .as_array()
        .into_iter()
        .flatten()
        .filter(|release| !js::flag(release, "draft", false))
        .collect();
    if releases.is_empty() {
        return Err(Error::new(format!(
            "{repo} publishes no releases, so there is nothing ready to install"
        )));
    }
    // One that has only pre-releases has no latest.
    let latest = http::get_json(&format!("{API}/{repo}/releases/latest")).unwrap_or_default();
    let latest = js::text(&latest, "tag_name");
    // The newest, then others: a project can release several products.
    releases.sort_by_key(|release| {
        let prerelease = js::flag(release, "prerelease", false);
        (js::text(release, "tag_name") != latest, prerelease)
    });
    let suitable = releases.iter().find_map(|release| {
        let names = list(release, "assets");
        let asset = match &wanted {
            Some(wanted) => names.into_iter().find(|name| name == wanted),
            None => choose_asset(names, SYSTEM),
        };
        Some((js::text(release, "tag_name"), asset?))
    });
    let Some((tag, asset)) = suitable else {
        return Err(Error::new(match wanted {
            Some(wanted) => format!("The recent releases of {repo} have no file {wanted}"),
            None => format!(
                "{repo} has no ready-made download for {SYSTEM}. It would have to be built from source, which this cannot do"
            ),
        }));
    };
    if !is_match(regex!(r"\A[A-Za-z0-9._+~@/-]+\z"), tag) || !is_safe_name(asset) {
        return Err(Error::new(format!(
            "The release of {repo} has a name that cannot be used"
        )));
    }
    let template = find_template(tag, asset)?;
    Ok(FoundRelease {
        version: template.version,
        tag: template.tag,
        asset: template.asset,
        pattern: template.pattern.into(),
        list_tags: tag != latest || tag.contains(['/', '@']),
        readme: fetch_readme(&repo),
        about,
        repo,
    })
}

/// The folder in added-apps for a project's name.
pub fn app_id(name: &str) -> String {
    let id = regex!(r"[^a-z0-9]+")
        .replace_all(&name.to_lowercase(), "-")
        .into_owned();
    let id = id.trim_matches('-');
    if id.starts_with(|first: char| first.is_ascii_lowercase()) {
        id.into()
    } else {
        format!("app-{id}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::platform::X86_64;

    #[test]
    fn links() {
        for link in [
            "https://github.com/a/b",
            "github.com/a/b.git",
            "a/b",
            "https://github.com/a/b/tree/main?x=1#readme",
        ] {
            assert_eq!(parse_link(link).unwrap(), ("a/b".into(), None));
        }
        assert_eq!(
            parse_link("https://github.com/a/b/releases/download/v1/b_1_amd64.deb").unwrap(),
            ("a/b".into(), Some("b_1_amd64.deb".into()))
        );
        for link in [
            "https://gitlab.com/a/b",
            "https://github.com.evil.io/a/b",
            "https://github.com/a",
            "file:///etc/passwd",
            "a/b;rm",
            "",
        ] {
            assert!(parse_link(link).is_err(), "{link}");
        }
    }

    #[test]
    fn the_right_file_is_chosen() {
        for (names, wanted) in [
            (
                &[
                    "hyperfine_2_amd64.deb",
                    "hyperfine_2_arm64.deb",
                    "hyperfine-v2-x86_64-unknown-linux-gnu.tar.gz",
                    "x86_64-pc-windows.zip",
                ][..],
                Some("hyperfine_2_amd64.deb"),
            ),
            (
                &[
                    "a-x86_64-unknown-linux-gnu.tar.gz",
                    "a-x86_64-unknown-linux-musl.tar.gz",
                    "a-x86_64-apple-darwin.tar.gz",
                ],
                Some("a-x86_64-unknown-linux-musl.tar.gz"),
            ),
            (
                &[
                    "jq-linux-amd64",
                    "jq-linux-arm64",
                    "jq-linux-amd64.sha256",
                    "jq-macos-amd64",
                ],
                Some("jq-linux-amd64"),
            ),
            (
                &[
                    "App-1.2.AppImage",
                    "App-1.2-arm64.AppImage",
                    "App.dmg",
                    "latest-linux.yml",
                ],
                Some("App-1.2.AppImage"),
            ),
            (
                &["tool-darwin-arm64.tgz", "tool-1.0-src.tar.gz", "tool.exe"],
                None,
            ),
        ] {
            assert_eq!(choose_asset(names.iter().copied(), X86_64), wanted);
        }
        for (names, wanted) in [
            (
                &[
                    "tool_2_amd64.deb",
                    "tool_2_armhf.deb",
                    "tool-v2-aarch64-unknown-linux-gnu.tar.gz",
                    "tool-v2-aarch64-unknown-linux-musl.tar.gz",
                    "tool-v2-armv7-unknown-linux-gnueabihf.tar.gz",
                    "tool-v2-aarch64-apple-darwin.tar.gz",
                ][..],
                Some("tool-v2-aarch64-unknown-linux-musl.tar.gz"),
            ),
            (
                &["jq-linux-amd64", "jq-linux-arm64"],
                Some("jq-linux-arm64"),
            ),
            (&["App-1.2.AppImage", "tool-linux.tar.gz"], None),
        ] {
            assert_eq!(choose_asset(names.iter().copied(), AARCH64), wanted);
        }
    }

    #[test]
    fn version_templates() {
        for (tag, asset, wanted) in [
            (
                "v1.2.3",
                "a_1.2.3_amd64.deb",
                ["1.2.3", "v{v}", "a_{v}_amd64.deb", r"\d+(?:\.\d+)+"],
            ),
            (
                "cli-v0.4",
                "cli-linux",
                ["0.4", "cli-v{v}", "cli-linux", r"\d+(?:\.\d+)+"],
            ),
            (
                "r12",
                "a-r12-x86_64.zip",
                ["12", "r{v}", "a-r{v}-x86_64.zip", r"\d+"],
            ),
        ] {
            let found = find_template(tag, asset).unwrap();
            assert_eq!(
                [&found.version, &found.tag, &found.asset, found.pattern],
                wanted
            );
        }
        assert!(find_template("nightly", "a").is_err());
    }

    #[test]
    fn ids() {
        assert_eq!(
            ["Hex_Tool", "7zip", "x.y-"].map(app_id),
            ["hex-tool", "app-7zip", "x-y"]
        );
    }
}
