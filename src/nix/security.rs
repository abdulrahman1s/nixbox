//! Known flaws in the installed system that are worth acting on.
//!
//! Asks the US vulnerability database (NVD) for two lists: flaws known to be
//! used in attacks, and critical ones of the past year. That is about 3 MB;
//! scanning for everything would take hundreds. Packages are matched by name
//! and version, so a flaw can be listed that Nix's package has already fixed
//! with a patch.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use gtk::glib;
use serde_json::Value;

use crate::config::settings::SETTINGS;
use crate::nix::sizes;
use crate::structures::{Finding, Flaw, SecurityReport};
use crate::utils::{
    Error, Result, captures, collapse_whitespace, group, http, json as js, now, process, regex,
    resolve, unique, version_key,
};

const API: &str = "https://services.nvd.nist.gov/rest/json/cves/2.0";

/// Days; the longest period one request may cover.
const WINDOW: i32 = 119;

const WINDOWS: i32 = 3;

const SYSTEM: &str = "/run/current-system";

/// Names in the database that differ from the ones in nixpkgs.
const ALIASES: [(&str, &str, &str); 5] = [
    ("apache", "http-server", "apache-httpd"),
    ("nodejs", "node.js", "nodejs"),
    ("python", "python", "python3"),
    ("google", "chrome", "chromium"),
    ("videolan", "vlc-media-player", "vlc"),
];

/// Store paths by name and version.
type Installed = HashMap<String, HashMap<String, String>>;

/// An entry of the database, and whether it is known to be used in attacks.
type Known = (Value, bool);

fn fetch_flaws() -> Result<Vec<Known>> {
    let now = glib::DateTime::now_utc().map_err(|error| Error::new(error.to_string()))?;
    let moment = |days: i32| {
        let time = now
            .add_days(-days)
            .and_then(|time| time.format("%Y-%m-%dT%H:%M:%S"));
        time.map_err(|error| Error::new(error.to_string()))
            .map(|time| http::encode(&format!("{time}.000")))
    };
    let mut queries = vec!["hasKev&noRejected".to_owned()];
    for number in 0..WINDOWS {
        queries.push(format!(
            "noRejected&cvssV3Severity=CRITICAL&pubStartDate={}&pubEndDate={}",
            moment(WINDOW * (number + 1))?,
            moment(WINDOW * number)?
        ));
    }
    let answers = process::parallel_map(&queries, 2, |query| {
        http::get_json(&format!("{API}?{query}"))
    });
    let (mut found, mut seen) = (Vec::new(), HashSet::new());
    for (number, answer) in answers.into_iter().enumerate() {
        let mut answer = answer?;
        for entry in answer["vulnerabilities"]
            .as_array_mut()
            .into_iter()
            .flatten()
        {
            let cve = entry["cve"].take();
            if seen.insert(js::text(&cve, "id").to_owned()) {
                found.push((cve, number == 0));
            }
        }
    }
    Ok(found)
}

/// Everything a system uses.
fn fetch_installed(system: &Path) -> Result<Installed> {
    let mut command = Command::new("nix-store");
    command.args(["--query", "--requisites"]).arg(system);
    let listed = process::run(&mut command)
        .ok()
        .filter(process::Output::success);
    let listed = listed.ok_or_else(|| Error::new("the installed packages could not be listed"))?;
    let package = regex!(
        r"\A(.+?)-(\d[\w.+]*)(?:-(?:bin|dev|lib|out|man|doc|info|data|debug|static|terminfo|modules|unwrapped|wrapped|getent|sandboxed))*\z"
    );
    let mut installed = Installed::new();
    for path in listed.out.split_whitespace() {
        if let Some(found) = path.get(44..).and_then(|name| captures(package, name)) {
            installed
                .entry(group(&found, 1).to_lowercase())
                .or_default()
                .insert(group(&found, 2).into(), path.into());
        }
    }
    // The kernel's package name holds its flavour, e.g. linux-cachyos.
    let modules = fs::read_dir(system.join("kernel-modules/lib/modules"));
    for folder in modules.into_iter().flatten().flatten() {
        let name = folder.file_name().to_string_lossy().into_owned();
        let version = captures(regex!(r"\A[\d.]+"), &name)
            .map(|found| group(&found, 0).trim_end_matches('.').to_owned());
        let place = resolve(&folder.path()).to_string_lossy().into_owned();
        if let (Some(version), Some((path, _))) = (version, place.split_once("/lib/")) {
            installed.insert(
                "linux-kernel".into(),
                HashMap::from([(version, path.into())]),
            );
        }
    }
    Ok(installed)
}

/// Whether a flaw applies to a version. Never without any limit.
fn applies_to(matched: &Value, listed: &str, version: &str) -> bool {
    let limit = |name: &str| {
        let limit = js::text(matched, name);
        (!limit.is_empty()).then(|| version_key(limit))
    };
    let version = version_key(version);
    let (until, before) = (limit("versionEndIncluding"), limit("versionEndExcluding"));
    let (from, after) = (
        limit("versionStartIncluding"),
        limit("versionStartExcluding"),
    );
    if until.is_some() || before.is_some() {
        return until.is_none_or(|limit| version <= limit)
            && before.is_none_or(|limit| version < limit)
            && from.is_none_or(|limit| version >= limit)
            && after.is_none_or(|limit| version > limit);
    }
    // Every version ever, or unknown, says nothing about this one.
    from.is_none()
        && after.is_none()
        && !["*", "-"].contains(&listed)
        && version == version_key(listed)
}

fn list<'a>(value: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> + use<'a> {
    value
        .get(name)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// Whether a flaw only exists on another system, such as Windows.
fn is_elsewhere(configuration: &Value) -> bool {
    js::text(configuration, "operator") == "AND"
        && list(configuration, "nodes").any(|node| {
            let mut platforms = list(node, "cpeMatch").peekable();
            platforms.peek().is_some()
                && platforms.all(|matched| {
                    let name = js::text(matched, "criteria").split(':').nth(4);
                    let name = name.unwrap_or_default();
                    !js::flag(matched, "vulnerable", true)
                        && !name.contains("linux")
                        && !name.contains("nixos")
                })
        })
}

/// The installed packages a flaw applies to, with their version.
fn find_affected<'a>(cve: &Value, installed: &'a Installed) -> HashSet<(&'a str, &'a str)> {
    let mut hits = HashSet::new();
    let matches = list(cve, "configurations")
        .filter(|configuration| !is_elsewhere(configuration))
        .flat_map(|configuration| list(configuration, "nodes"))
        .flat_map(|node| list(node, "cpeMatch"));
    for matched in matches {
        let criteria = js::text(matched, "criteria").replace("\\:", "\0");
        let fields: Vec<&str> = criteria.split(':').collect();
        let vulnerable = js::flag(matched, "vulnerable", false);
        if !vulnerable || fields.len() < 11 || fields[2] == "h" {
            continue;
        }
        if !["*", "-", "linux", "linux_kernel", "unix"].contains(&fields[10]) {
            continue;
        }
        let name = fields[4].replace('\\', "").replace('_', "-").to_lowercase();
        let alias = ALIASES
            .iter()
            .find(|(vendor, product, _)| *vendor == fields[3] && *product == name);
        let name = alias.map_or(name.as_str(), |(_, _, ours)| ours);
        let Some((name, versions)) = installed.get_key_value(name) else {
            continue;
        };
        let listed = fields[5].replace('\\', "");
        let affected = versions
            .keys()
            .filter(|version| applies_to(matched, &listed, version));
        hits.extend(affected.map(|version| (name.as_str(), version.as_str())));
    }
    hits
}

fn score(cve: &Value) -> f64 {
    [
        "cvssMetricV31",
        "cvssMetricV30",
        "cvssMetricV40",
        "cvssMetricV2",
    ]
    .into_iter()
    .map(|kind| list(&cve["metrics"], kind))
    .find_map(|metrics| {
        metrics
            .filter_map(|metric| metric["cvssData"]["baseScore"].as_f64())
            .reduce(f64::max)
    })
    .unwrap_or(0.0)
}

/// The flaws a package's build recipe names in a patch, so has fixed.
fn find_patched(path: &str, ids: &[String]) -> Vec<String> {
    let mut command = Command::new("nix");
    command.args(["derivation", "show", path]);
    let recipe = process::run(&mut command).map_or(String::new(), |done| done.out.to_lowercase());
    let mut ids = ids.to_vec();
    ids.retain(|id| recipe.contains(&id.to_lowercase()));
    ids
}

/// Findings for the installed packages, most urgent first.
fn assess(
    flaws: &[Known],
    installed: &Installed,
    prepared: &Installed,
    find_patched: &dyn Fn(&str, &[String]) -> Vec<String>,
) -> Vec<Finding> {
    // Of each package: its flaws, and whether the prepared update is free of them.
    let mut grouped: HashMap<(&str, &str), Vec<(Flaw, bool)>> = HashMap::new();
    for (cve, attacked) in flaws {
        let affected = find_affected(cve, installed);
        if affected.is_empty() {
            continue;
        }
        let still = find_affected(cve, prepared);
        let text = list(cve, "descriptions").find(|text| js::text(text, "lang") == "en");
        let flaw = Flaw {
            id: js::text(cve, "id").into(),
            score: score(cve),
            attacked: *attacked,
            summary: collapse_whitespace(text.map_or("", |text| js::text(text, "value"))),
        };
        for (package, version) in affected {
            let gone = !still.iter().any(|(name, _)| *name == package);
            grouped
                .entry((package, version))
                .or_default()
                .push((flaw.clone(), gone));
        }
    }

    let mut findings = Vec::new();
    for ((package, version), mut entries) in grouped {
        let ids: Vec<String> = entries.iter().map(|(flaw, _)| flaw.id.clone()).collect();
        let patched = find_patched(&installed[package][version], &ids);
        entries.retain(|(flaw, _)| !patched.contains(&flaw.id));
        if entries.is_empty() {
            continue;
        }
        let newer = prepared
            .get(package)
            .and_then(|versions| versions.keys().max_by_key(|version| version_key(version)))
            .filter(|newer| version_key(newer) > version_key(version))
            .filter(|_| entries.iter().all(|(_, gone)| *gone));
        entries.sort_by(|(one, _), (other, _)| {
            let order = other.attacked.cmp(&one.attacked);
            order.then(other.score.total_cmp(&one.score))
        });
        findings.push(Finding {
            package: package.into(),
            version: version.into(),
            fixed: newer.cloned(),
            flaws: entries.into_iter().map(|(flaw, _)| flaw).collect(),
            used_by: Vec::new(),
        });
    }
    findings.sort_by(|one, other| {
        let key = |found: &Finding| (Reverse(found.attacked()), found.fixed.is_none());
        key(one)
            .cmp(&key(other))
            .then(other.flaws[0].score.total_cmp(&one.flaws[0].score))
            .then_with(|| one.package.cmp(&other.package))
    });
    findings
}

/// The system update that is already downloaded.
fn prepared_system() -> Option<PathBuf> {
    let path = SETTINGS.system.as_ref()?.prefetched_system.as_ref()?;
    let path = PathBuf::from(path);
    path.exists().then(|| resolve(&path))
}

/// Check the running system. Takes a while.
pub fn fetch(state: &Path) -> Result<SecurityReport> {
    let system = resolve(Path::new(SYSTEM));
    let prepared = prepared_system();
    let (flaws, installed, next, graph) = std::thread::scope(|scope| {
        let flaws = scope.spawn(fetch_flaws);
        let installed = scope.spawn(|| fetch_installed(&system));
        let next = scope.spawn(|| {
            prepared
                .as_deref()
                .map_or(Ok(Installed::new()), fetch_installed)
        });
        let graph = sizes::fetch(&system);
        let failed = |_| Error::new("the check ended early");
        Ok::<_, Error>((
            flaws.join().map_err(failed)??,
            installed.join().map_err(failed)??,
            next.join().map_err(failed)??,
            graph.map_err(Error::new)?.0,
        ))
    })?;
    let mut findings = assess(&flaws, &installed, &next, &find_patched);
    for found in &mut findings {
        if let Some(place) = graph.find(&installed[&found.package][&found.version]) {
            let apps = graph.used_by(place).into_iter().map(|app| app.name.clone());
            found.used_by = unique(apps);
        }
    }
    let report = SecurityReport {
        checked: now(),
        system: system.to_string_lossy().into_owned(),
        findings,
    };
    save(state, &report);
    Ok(report)
}

fn save(state: &Path, report: &SecurityReport) {
    let saved = fs::create_dir_all(state)
        .and_then(|()| fs::write(state.join("security.json"), js::to_ascii(report)));
    if let Err(error) = saved {
        log::warn!("the security report could not be kept: {error}");
    }
}

/// The previous check, unless the system has changed since.
pub fn load(state: &Path) -> Option<SecurityReport> {
    load_for(state, Path::new(SYSTEM))
}

fn load_for(state: &Path, system: &Path) -> Option<SecurityReport> {
    let saved = fs::read(state.join("security.json")).ok()?;
    let report: SecurityReport = serde_json::from_slice(&saved).ok()?;
    (Path::new(&report.system) == resolve(system)).then_some(report)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    struct Case {
        product: &'static str,
        vendor: &'static str,
        target: &'static str,
        listed: &'static str,
    }

    const TOOL: Case = Case {
        product: "tool",
        vendor: "v",
        target: "*",
        listed: "*",
    };

    fn flaw(id: &str, case: &Case, score: f64, limits: &[(&str, &str)]) -> Value {
        let criteria = format!(
            "cpe:2.3:a:{}:{}:{}:*:*:*:*:{}:*:*",
            case.vendor, case.product, case.listed, case.target
        );
        let mut matched = json!({"vulnerable": true, "criteria": criteria});
        for (name, limit) in limits {
            matched[*name] = json!(limit);
        }
        json!({"id": id, "descriptions": [{"lang": "en", "value": "Bad."}],
            "metrics": {"cvssMetricV31": [{"cvssData": {"baseScore": score}}]},
            "configurations": [{"nodes": [{"cpeMatch": [matched]}]}]})
    }

    fn packages(found: &[(&str, &str, &str)]) -> Installed {
        found
            .iter()
            .map(|(name, version, path)| {
                let versions = HashMap::from([((*version).to_owned(), (*path).to_owned())]);
                ((*name).to_owned(), versions)
            })
            .collect()
    }

    fn installed() -> Installed {
        packages(&[("tool", "1.5", "/tool"), ("apache-httpd", "2.4", "/httpd")])
    }

    #[test]
    fn versions() {
        for (limits, hit) in [
            (&[("versionEndExcluding", "1.6")][..], true),
            (&[("versionEndExcluding", "1.5")], false),
            (&[("versionEndIncluding", "1.5")], true),
            (&[("versionStartIncluding", "1.0")], false),
            (
                &[
                    ("versionStartIncluding", "1.5.1"),
                    ("versionEndExcluding", "2"),
                ],
                false,
            ),
            (&[], false),
        ] {
            let cve = flaw("CVE-1", &TOOL, 9.8, limits);
            assert_eq!(
                !find_affected(&cve, &installed()).is_empty(),
                hit,
                "{limits:?}"
            );
        }
        let exact = Case {
            listed: "1.5",
            ..TOOL
        };
        assert!(!find_affected(&flaw("CVE-1", &exact, 9.8, &[]), &installed()).is_empty());
    }

    #[test]
    fn only_the_same_software() {
        let limits = [("versionEndExcluding", "9")];
        let hits = |cve: &Value| find_affected(cve, &installed()).len();
        let plugin = Case {
            target: "wordpress",
            ..TOOL
        };
        assert_eq!(hits(&flaw("CVE-1", &plugin, 9.8, &limits)), 0);
        for (vendor, wanted) in [("akka", 0), ("apache", 1)] {
            let server = Case {
                product: "http_server",
                vendor,
                ..TOOL
            };
            assert_eq!(hits(&flaw("CVE-1", &server, 9.8, &limits)), wanted);
        }
        let mut windows = flaw("CVE-1", &TOOL, 9.8, &limits);
        let configuration = &mut windows["configurations"][0];
        configuration["operator"] = json!("AND");
        let platform = json!({"cpeMatch": [{"vulnerable": false,
            "criteria": "cpe:2.3:o:microsoft:windows:-:*:*:*:*:*:*:*"}]});
        configuration["nodes"]
            .as_array_mut()
            .unwrap()
            .push(platform);
        assert_eq!(hits(&windows), 0);
    }

    #[test]
    fn worst_first_and_what_is_fixed() {
        let limits = [("versionEndExcluding", "1.6")];
        let flaws = [
            (flaw("CVE-1", &TOOL, 9.8, &limits), false),
            (flaw("CVE-2", &TOOL, 7.5, &limits), true),
            (flaw("CVE-3", &TOOL, 9.8, &limits), false),
        ];
        let patched = |_: &str, _: &[String]| vec!["CVE-3".to_owned()];
        let next = packages(&[("tool", "1.6", "/new")]);
        let found = assess(&flaws, &installed(), &next, &patched);
        let ids: Vec<&str> = found[0].flaws.iter().map(|flaw| flaw.id.as_str()).collect();
        assert_eq!((found.len(), ids), (1, vec!["CVE-2", "CVE-1"]));
        assert_eq!(
            (found[0].fixed.as_deref(), found[0].attacked()),
            (Some("1.6"), true)
        );
        let next = packages(&[("tool", "1.5.1", "/new")]);
        assert_eq!(assess(&flaws, &installed(), &next, &patched)[0].fixed, None);

        let folder = tempfile::tempdir().unwrap();
        let report = SecurityReport {
            checked: 1.5,
            system: resolve(folder.path()).to_string_lossy().into(),
            findings: found,
        };
        save(folder.path(), &report);
        assert_eq!(load_for(folder.path(), folder.path()), Some(report));
        assert_eq!(load_for(folder.path(), Path::new("/")), None);
    }
}
