//! What nixpkgs offers: a local index of the package list that NixOS publishes
//! for its channel, so that searching asks nobody and evaluates nothing.

use std::fs;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use fancy_regex::Regex;
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::Value;

use crate::structures::CatalogPackage;
use crate::utils::{Error, Result, http, is_match};

const URL: &str = "https://channels.nixos.org/nixos-unstable/packages.json.br";

/// How long the list is used before it is fetched again.
const AGE: Duration = Duration::from_secs(7 * 24 * 3600);

/// What to look at before searching. Packages the list does not have are left
/// out.
const PICKS: [(&str, &[&str]); 7] = [
    (
        "Internet",
        &[
            "firefox",
            "thunderbird",
            "signal-desktop",
            "telegram-desktop",
            "vesktop",
            "qbittorrent",
            "localsend",
            "element-desktop",
        ],
    ),
    (
        "Media",
        &[
            "vlc",
            "obs-studio",
            "gimp",
            "inkscape",
            "krita",
            "blender",
            "audacity",
            "kdePackages.kdenlive",
            "spotify",
            "jellyfin-desktop",
        ],
    ),
    (
        "Office",
        &[
            "libreoffice",
            "obsidian",
            "zotero",
            "xournalpp",
            "kdePackages.okular",
            "anki",
        ],
    ),
    (
        "Development",
        &[
            "vscodium",
            "zed-editor",
            "dbeaver-bin",
            "bruno",
            "godot",
            "gitg",
            "ghidra",
            "meld",
        ],
    ),
    (
        "Games",
        &[
            "heroic",
            "prismlauncher",
            "lutris",
            "retroarch",
            "luanti",
            "supertuxkart",
        ],
    ),
    (
        "System",
        &[
            "gparted",
            "btop",
            "keepassxc",
            "syncthing",
            "pika-backup",
            "mission-center",
            "resources",
        ],
    ),
    (
        "Terminal",
        &[
            "ripgrep", "fd", "fzf", "bat", "yt-dlp", "ffmpeg", "tealdeer", "lazygit",
        ],
    ),
];

/// Reads the members of "packages" one at a time: as a whole, the list takes
/// gigabytes of memory.
#[derive(Default)]
struct Reader {
    packages: Vec<CatalogPackage>,
    seen: bool,
}

struct Members<'a>(&'a mut Vec<CatalogPackage>);

impl<'de> Visitor<'de> for &mut Reader {
    type Value = ();

    fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str("the package list")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(name) = map.next_key::<String>()? {
            if name == "packages" {
                self.seen = true;
                map.next_value_seed(Members(&mut self.packages))?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for Members<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<(), D::Error> {
        from.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Members<'_> {
    type Value = ();

    fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str("packages by their attribute")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some((attribute, value)) = map.next_entry::<String, Value>()? {
            self.0
                .extend(CatalogPackage::from_listed(&attribute, &value));
        }
        Ok(())
    }
}

fn unreachable() -> Error {
    Error::new("cannot reach channels.nixos.org; check your connection")
}

fn read_list(from: impl Read) -> Result<Vec<CatalogPackage>> {
    let mut reader = Reader::default();
    let mut list = serde_json::Deserializer::from_reader(BufReader::with_capacity(1 << 18, from));
    match list.deserialize_map(&mut reader) {
        Err(error) if error.is_io() => Err(unreachable()),
        Err(_) if reader.seen => Err(Error::new("the package list ended too early")),
        Ok(()) if reader.seen => Ok(reader.packages),
        _ => Err(Error::new("the package list does not look as expected")),
    }
}

fn saved_file(state: &Path) -> PathBuf {
    state.join("cache/nixpkgs.json.gz")
}

/// Whether there is a list that need not be fetched again.
pub fn is_fresh(state: &Path) -> bool {
    is_recent(&saved_file(state))
}

fn is_recent(file: &Path) -> bool {
    let time = file.metadata().and_then(|about| about.modified());
    time.is_ok_and(|time| time.elapsed().is_ok_and(|age| age < AGE))
}

fn read_saved(file: &Path) -> Option<Vec<CatalogPackage>> {
    let packed = GzDecoder::new(BufReader::new(fs::File::open(file).ok()?));
    serde_json::from_reader(BufReader::new(packed)).ok()
}

fn save(file: &Path, packages: &[CatalogPackage]) -> std::io::Result<()> {
    fs::create_dir_all(file.parent().unwrap_or(file))?;
    let temporary = file.with_extension(format!("gz.{}", std::process::id()));
    let mut packed = GzEncoder::new(fs::File::create(&temporary)?, Compression::new(5));
    packed.write_all(&serde_json::to_vec(packages)?)?;
    packed.finish()?;
    fs::rename(temporary, file)
}

fn keep(file: &Path, packages: &[CatalogPackage]) {
    if let Err(error) = save(file, packages) {
        log::warn!("the package list could not be kept: {error}");
    }
}

fn download() -> Result<Vec<CatalogPackage>> {
    let headers = [("Accept-Encoding".to_owned(), "br".to_owned())];
    let answer = http::open(URL, &headers).map_err(|_| unreachable())?;
    let body = answer.into_body().into_reader();
    read_list(brotli_decompressor::Decompressor::new(body, 1 << 18))
}

/// The packages, from the last time when that is recent or all there is.
/// Getting the list anew takes about ten seconds.
pub fn fetch(state: &Path) -> Result<Vec<CatalogPackage>> {
    fetch_with(&saved_file(state), is_recent, download)
}

/// The list as it is now. Fails when it cannot be downloaded.
pub fn refresh(state: &Path) -> Result<Vec<CatalogPackage>> {
    let packages = download()?;
    keep(&saved_file(state), &packages);
    Ok(packages)
}

fn fetch_with(
    file: &Path,
    is_recent: impl Fn(&Path) -> bool,
    download: impl Fn() -> Result<Vec<CatalogPackage>>,
) -> Result<Vec<CatalogPackage>> {
    if is_recent(file)
        && let Some(packages) = read_saved(file)
    {
        return Ok(packages);
    }
    match download() {
        Ok(packages) => {
            keep(file, &packages);
            Ok(packages)
        }
        Err(error) => read_saved(file).ok_or(error),
    }
}

fn is_separator(character: char) -> bool {
    matches!(character, '-' | '_' | '.' | ' ')
}

fn without_separators(text: &str) -> String {
    text.to_lowercase().replace(is_separator, "")
}

/// The best matches first: by name, then by what the package is.
pub fn search<'a>(
    packages: &'a [CatalogPackage],
    text: &str,
    most: usize,
) -> Vec<&'a CatalogPackage> {
    let whole = without_separators(text);
    if whole.is_empty() {
        return Vec::new();
    }
    let lower = text.to_lowercase();
    let words: Vec<(&str, Option<Regex>)> = lower
        .split(is_separator)
        .filter(|word| !word.is_empty())
        .map(|word| {
            let pattern = format!(r"\b{}", fancy_regex::escape(word));
            (word, Regex::new(&pattern).ok())
        })
        .collect();
    let score = |package: &CatalogPackage, short: &str| {
        if whole == short || whole == without_separators(&package.name) {
            return Some(0);
        }
        if let Some(place) = short.find(&whole) {
            return Some(if place == 0 { 1 } else { 2 });
        }
        let summary = package.summary.to_lowercase();
        let named = |(word, pattern): &(&str, Option<Regex>)| {
            short.contains(word)
                || pattern
                    .as_ref()
                    .is_some_and(|pattern| is_match(pattern, &summary))
        };
        words.iter().all(named).then_some(3)
    };
    let mut found: Vec<_> = packages
        .iter()
        .filter_map(|package| {
            let short = without_separators(package.short_name());
            let score = score(package, &short)?;
            // Without a command it is hardly a program; a long name is a variant.
            let order = (score, package.command.is_empty(), short.chars().count());
            Some((order, package))
        })
        .collect();
    found
        .sort_by(|(a, one), (b, other)| a.cmp(b).then_with(|| one.attribute.cmp(&other.attribute)));
    found.truncate(most);
    found.into_iter().map(|(_, package)| package).collect()
}

/// Packages by category, for the first look.
pub fn picks(packages: &[CatalogPackage]) -> Vec<(&'static str, Vec<&CatalogPackage>)> {
    let find = |name: &&str| packages.iter().find(|package| package.attribute == *name);
    PICKS
        .iter()
        .map(|(title, names)| (*title, names.iter().filter_map(find).collect::<Vec<_>>()))
        .filter(|(_, found)| !found.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn package(attribute: &str, summary: &str, command: &str) -> CatalogPackage {
        CatalogPackage {
            attribute: attribute.into(),
            name: attribute.into(),
            version: "1".into(),
            summary: summary.into(),
            homepage: String::new(),
            free: true,
            command: command.into(),
        }
    }

    #[test]
    fn only_usable_programs_are_kept() {
        let list = json!({"version": 2, "packages": {
            "tool": {"pname": "tool", "version": "1.0", "meta": {
                "description": "Does {odd}  things", "homepage": ["https://a", "b"],
                "license": {"free": false}, "mainProgram": "tl"}},
            "python3Packages.tool": {"version": "1", "meta": {}},
            "kdePackages.kate": {"version": "2", "meta": {"platforms": ["x86_64-linux", "aarch64-linux"]}},
            "mac": {"version": "1", "meta": {"platforms": ["aarch64-darwin"]}},
            "old": {"version": "1", "meta": {"insecure": true}}}});
        let text = list.to_string();
        let found = read_list(text.as_bytes()).unwrap();
        assert_eq!(
            serde_json::to_value(&found).unwrap(),
            json!([
                [
                    "tool",
                    "tool",
                    "1.0",
                    "Does {odd} things",
                    "https://a",
                    false,
                    "tl"
                ],
                [
                    "kdePackages.kate",
                    "kdePackages.kate",
                    "2",
                    "",
                    "",
                    true,
                    ""
                ]
            ])
        );
        for broken in [&text[..200], "<html>", "{}"] {
            assert!(read_list(broken.as_bytes()).is_err());
        }
    }

    #[test]
    fn licenses() {
        for (license, free) in [
            (json!(null), true),
            (json!("text"), true),
            (json!([{"free": true}, {"free": false}]), false),
            (json!({"licenses": [{}, {"free": false}]}), false),
        ] {
            let listed = json!({"meta": {"license": license}});
            assert_eq!(
                CatalogPackage::from_listed("a", &listed).unwrap().free,
                free
            );
        }
    }

    #[test]
    fn best_matches_first() {
        let packages = [
            package("orca-c", "", "x"),
            package("libvlc", "", ""),
            package("vlc", "Media player", "x"),
            package("mpv", "A media player for the terminal", "x"),
            package("vlc-bin", "", "x"),
        ];
        let names = |text: &str| -> Vec<&str> {
            search(&packages, text, 60)
                .iter()
                .map(|package| package.attribute.as_str())
                .collect()
        };
        assert_eq!(names("VLC"), ["vlc", "vlc-bin", "libvlc"]);
        assert_eq!(names("player media"), ["mpv", "vlc"]);
        assert_eq!(names("media-player"), ["mpv", "vlc"]);
        assert_eq!(names("orcac"), ["orca-c"]);
        assert!(names(" ").is_empty() && names("nothing").is_empty());
        assert_eq!(picks(&packages), [("Media", vec![&packages[2]])]);
    }

    #[test]
    fn without_network_the_last_list_does() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("cache/nixpkgs.json.gz");
        let offline = || Err(unreachable());
        assert!(fetch_with(&file, is_recent, offline).is_err());
        let list = [package("a", "é", "")];
        assert_eq!(
            fetch_with(&file, is_recent, || Ok(list.to_vec())).unwrap(),
            list
        );
        assert!(is_recent(&file));
        assert_eq!(fetch_with(&file, |_| false, offline).unwrap(), list);
    }
}
