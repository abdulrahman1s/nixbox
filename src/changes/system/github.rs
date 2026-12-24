//! What GitHub has for this system: new commits, CI, the binary cache and the
//! lock file.
//!
//! CI can move flake.lock every night, build the system and fill a binary
//! cache. When everything is published, it stores the digest of the flake.lock
//! it built in the cache, so the cache itself says which commit can be installed
//! without compiling. Without such a cache only the new commits are shown.
//! Nothing here needs a GitHub login.

use std::path::Path;

use gtk::glib;
use serde_json::{Map, Value, json};

use crate::config::{SETTINGS, System, registry};
use crate::nix::binary_cache;
use crate::structures::{CacheState, Commit, GithubStatus, VersionChange};
use crate::utils::{
    Error, Hasher, Result, cache, captures, first_chars, group, http, is_newer, json as js,
    process, regex, to_hex,
};

const API: &str = "https://api.github.com/repos";

/// Commits to compare with the cache.
const LOCKS: usize = 6;

fn non_empty(text: Option<&String>) -> Option<&str> {
    text.map(String::as_str).filter(|text| !text.is_empty())
}

fn options() -> Option<&'static System> {
    SETTINGS.system.as_ref()
}

pub fn branch() -> &'static str {
    options()
        .and_then(|options| non_empty(options.branch.as_ref()))
        .unwrap_or("main")
}

fn cache_workflow() -> Option<&'static str> {
    options().and_then(|options| non_empty(options.cache_workflow.as_ref()))
}

fn update_workflow() -> Option<&'static str> {
    options().and_then(|options| non_empty(options.update_workflow.as_ref()))
}

/// CI's own cache.
fn ci_cache() -> Option<&'static str> {
    options()
        .and_then(|options| non_empty(options.cache.as_ref()))
        .map(|address| address.trim_end_matches('/'))
}

/// The configuration's owner/name on GitHub.
pub fn repo_name(repo: &Path) -> Result<String> {
    if let Some(name) = options().and_then(|options| non_empty(options.repo.as_ref())) {
        return Ok(name.into());
    }
    let url =
        process::git(repo, &["remote", "get-url", "origin"]).map_or(String::new(), |done| done.out);
    let found = captures(
        regex!(r"github\.com[:/]([\w.-]+/[\w.-]+?)(?:\.git)?\s*$"),
        &url,
    );
    let found = found.ok_or_else(|| {
        Error::new("your configuration has no GitHub address; set programs.nixbox.system.repo")
    })?;
    Ok(group(&found, 1).into())
}

/// Where the answers come from.
trait Api {
    fn json(&self, url: &str) -> Result<Value>;
    fn file(&self, name: &str, sha: &str, path: &str) -> Result<Vec<u8>>;
    /// The digest of the lock file whose system is completely in the cache.
    fn published(&self) -> Option<String>;
    fn has_cache(&self) -> bool;
}

struct RemoteApi;

impl Api for RemoteApi {
    fn json(&self, url: &str) -> Result<Value> {
        http::get_json(url)
    }

    fn file(&self, name: &str, sha: &str, path: &str) -> Result<Vec<u8>> {
        http::get(&format!(
            "https://raw.githubusercontent.com/{name}/{sha}/{path}"
        ))
    }

    fn published(&self) -> Option<String> {
        let (wanted, place) = (
            ci_cache()?,
            options().and_then(|options| non_empty(options.cache_digest.as_ref()))?,
        );
        let (address, headers) = binary_cache::fetch_caches()
            .into_iter()
            .find(|(address, _)| address == wanted)?;
        let answer =
            String::from_utf8(http::read(&format!("{address}/{place}"), &headers, None).ok()?)
                .ok()?;
        Some(first_chars(answer.trim(), 200).into())
    }

    fn has_cache(&self) -> bool {
        ci_cache().is_some()
    }
}

fn lock_digest(lock: &[u8]) -> String {
    let mut hasher = Hasher::new("sha256").expect("a known algorithm");
    hasher.update(lock);
    to_hex(&hasher.finalize())
}

fn parse_time(stamp: &str) -> i64 {
    glib::DateTime::from_iso8601(stamp, None).map_or(0, |time| time.to_unix())
}

fn is_run_of(run: &Value, workflow: Option<&str>) -> bool {
    let path = js::text(run, "path").split('@').next().unwrap_or_default();
    workflow.is_some_and(|file| path.rsplit('/').next() == Some(file) && path.contains('/'))
}

/// The state of the newest commit, and the run that says so. `runs` newest
/// first; `matches`: the cache was filled from the same lock file.
fn cache_state<'a>(tip: &str, runs: &'a [Value], matches: bool) -> (CacheState, Option<&'a Value>) {
    let building: Vec<&Value> = runs
        .iter()
        .filter(|run| is_run_of(run, cache_workflow()) || is_run_of(run, update_workflow()))
        .collect();
    let mut own = building
        .iter()
        .filter(|run| js::text(run, "head_sha") == tip && is_run_of(run, cache_workflow()))
        .peekable();
    // A commit can change packages without changing the lock file.
    if matches && (own.peek().is_none() || own.any(|run| js::text(run, "conclusion") == "success"))
    {
        return (CacheState::Ready, None);
    }
    // Whatever commit started it, a run builds the newest one.
    let active = building
        .iter()
        .filter(|run| js::text(run, "status") != "completed");
    if let Some(run) = active.min_by_key(|run| {
        (
            js::text(run, "status") != "in_progress",
            js::text(run, "created_at"),
        )
    }) {
        return (CacheState::Building, Some(run));
    }
    match building.first() {
        Some(run)
            if !["success", "cancelled", "skipped"].contains(&js::text(run, "conclusion")) =>
        {
            (CacheState::Failed, Some(run))
        }
        last => (CacheState::Waiting, last.copied()),
    }
}

/// How many nightly updates failed in a row, and the page of the last one.
fn count_failed_nights(runs: &[Value]) -> (usize, String) {
    let nights: Vec<&Value> = runs
        .iter()
        .filter(|run| is_run_of(run, update_workflow()))
        .collect();
    // One that runs now is a new attempt.
    let failed = nights
        .iter()
        .take_while(|run| js::text(run, "conclusion") == "failure")
        .count();
    (
        failed,
        if failed > 0 {
            js::text(nights[0], "html_url").into()
        } else {
            String::new()
        },
    )
}

/// The locked nodes of the inputs the flake names itself.
fn locked_inputs(lock: &Value) -> Map<String, Value> {
    let nodes = &lock["nodes"];
    let named = nodes[js::text(lock, "root")]["inputs"].as_object();
    named
        .into_iter()
        .flatten()
        .filter_map(|(name, node)| {
            Some((
                name.clone(),
                nodes.get(node.as_str()?)?.get("locked")?.clone(),
            ))
        })
        .collect()
}

fn lock_changes(ours: &Value, theirs: &Value) -> Vec<VersionChange> {
    let shown = |node: &Value| match node["lastModified"]
        .as_i64()
        .and_then(|time| glib::DateTime::from_unix_utc(time).ok())
    {
        Some(time) => time.format("%Y-%m-%d").map_or(String::new(), Into::into),
        None => first_chars(node["rev"].as_str().unwrap_or("?"), 7).into(),
    };
    let before = locked_inputs(ours);
    let changed = locked_inputs(theirs).into_iter().filter_map(|(name, new)| {
        let old = before
            .get(&name)
            .filter(|old| old["narHash"] != new["narHash"])?;
        Some(VersionChange {
            old: shown(old),
            new: shown(&new),
            name: if name == "nixpkgs" {
                "NixOS packages".into()
            } else {
                name
            },
        })
    });
    let mut changes: Vec<VersionChange> = changed.collect();
    changes.sort_by_key(|change| (change.name != "NixOS packages", change.name.to_lowercase()));
    changes
}

/// Only of apps without their own Update button; a system update leaves the
/// others alone (system.rs).
fn pin_changes(ours: &Value, theirs: &Value) -> Vec<VersionChange> {
    let changed = theirs
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(id, pin)| {
            let (app, old, new) = (
                registry::find_by_id(id),
                js::text(ours.get(id)?, "version"),
                js::text(pin, "version"),
            );
            if app.as_ref().is_some_and(|app| !app.hidden) || !is_newer(new, old) {
                return None;
            }
            Some(VersionChange {
                name: app.map_or_else(|| id.clone(), |app| app.name.clone()),
                old: old.into(),
                new: new.into(),
            })
        });
    changed.collect()
}

fn fetch_head(repo: &Path) -> String {
    process::git(repo, &["rev-parse", "HEAD"])
        .map_or(String::new(), |done| done.out.trim().to_owned())
}

fn cache_key(head: &str, prefetched: Option<&str>) -> Value {
    json!([head, prefetched])
}

/// The State of the last time, and when that was.
pub fn load(state: &Path, repo: &Path, prefetched: Option<&str>) -> Option<(GithubStatus, f64)> {
    cache::load(state, "github", &cache_key(&fetch_head(repo), prefetched))
}

/// The State. Fails when GitHub cannot be asked.
pub fn fetch(state: &Path, repo: &Path, prefetched: Option<&str>) -> Result<GithubStatus> {
    let head = fetch_head(repo);
    let found = fetch_from(&RemoteApi, repo, prefetched, &head)?;
    cache::save(state, "github", &found, &cache_key(&head, prefetched));
    Ok(found)
}

/// The digest of the lock file that the cache has everything for.
pub fn fetch_published() -> Option<String> {
    RemoteApi.published()
}

fn read_json_or_null(file: &Path) -> Value {
    std::fs::read(file)
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default()
}

fn fetch_from(
    source: &dyn Api,
    repo: &Path,
    prefetched: Option<&str>,
    head: &str,
) -> Result<GithubStatus> {
    let name = repo_name(repo)?;
    let list = |value: &Value, name: &str| value[name].as_array().cloned().unwrap_or_default();
    let (mut found, unpushed) = match source.json(&format!(
        "{API}/{name}/compare/{head}...{}?per_page=100",
        branch()
    )) {
        Ok(compared) => (
            list(&compared, "commits"),
            compared["behind_by"].as_u64().unwrap_or(0) > 0,
        ),
        // GitHub does not know the checkout's commit.
        Err(error) if error.status() == Some(404) => {
            let mut all = source
                .json(&format!(
                    "{API}/{name}/commits?sha={}&per_page=30",
                    branch()
                ))?
                .as_array()
                .cloned()
                .unwrap_or_default();
            all.reverse();
            (all, true)
        }
        Err(error) => return Err(error),
    };
    found.reverse();
    let commit = |entry: &Value| Commit {
        sha: js::text(entry, "sha").into(),
        date: first_chars(js::text(&entry["commit"]["committer"], "date"), 10).into(),
        title: js::text(&entry["commit"], "message")
            .split('\n')
            .next()
            .unwrap_or_default()
            .into(),
    };
    let commits: Vec<Commit> = found.iter().map(commit).collect();
    let runs = list(
        &source.json(&format!(
            "{API}/{name}/actions/runs?branch={}&per_page=40",
            branch()
        ))?,
        "workflow_runs",
    );
    let (failures, failure) = count_failed_nights(&runs);
    let Some(tip) = commits.first().map(|commit| commit.sha.clone()) else {
        return Ok(GithubStatus {
            failures,
            failure,
            unpushed,
            ..GithubStatus::nothing_new()
        });
    };

    let cached = source.published();
    let lock = source.file(&name, &tip, "flake.lock")?;
    let digest_of = lock_digest(&lock);
    let (mut state, mut run) = if source.has_cache() {
        cache_state(&tip, &runs, cached.as_ref() == Some(&digest_of))
    } else {
        (CacheState::Uncached, None)
    };
    if Some(tip.as_str()) == prefetched {
        (state, run) = (CacheState::Ready, None);
    }
    // Until CI is done, an older commit may still be ready: the one the cache
    // was filled from, or the one the background job already downloaded.
    let mut ready = (state == CacheState::Ready).then(|| tip.clone());
    for (number, commit) in commits.iter().enumerate() {
        if ready.is_some() {
            break;
        }
        let in_cache = || {
            Ok::<_, Error>(
                cached
                    == Some(lock_digest(&source.file(
                        &name,
                        &commit.sha,
                        "flake.lock",
                    )?)),
            )
        };
        if Some(commit.sha.as_str()) == prefetched
            || cached.is_some() && 0 < number && number < LOCKS && in_cache()?
        {
            ready = Some(commit.sha.clone());
        }
    }
    let chosen = ready.as_ref().unwrap_or(&tip);
    let read = |path: &str| match source.file(&name, chosen, path) {
        Ok(text) => http::parse_json(path, &text),
        Err(error) if error.status() == Some(404) => Ok(Value::Null), // a file that is not on GitHub yet
        Err(error) => Err(error),
    };
    let theirs = if *chosen == tip {
        http::parse_json("flake.lock", &lock)?
    } else {
        read("flake.lock")?
    };
    let mut changes = lock_changes(&read_json_or_null(&repo.join("flake.lock")), &theirs);
    changes.extend(pin_changes(
        &read_json_or_null(&repo.join(registry::shared_pins())),
        &read(registry::shared_pins())?,
    ));
    Ok(GithubStatus {
        cache: state,
        since: run.map_or(0, |run| parse_time(js::text(run, "run_started_at"))),
        run: run.map_or("", |run| js::text(run, "html_url")).into(),
        tip: Some(tip),
        digest: digest_of,
        commits,
        ready,
        changes,
        failures,
        failure,
        unpushed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structures::describe_status;

    fn run(sha: &str, file: Option<&str>, status: &str, conclusion: &str) -> Value {
        json!({"head_sha": sha, "path": format!(".github/workflows/{}", file.unwrap()), "status": status,
            "conclusion": if status == "completed" { json!(conclusion) } else { Value::Null },
            "created_at": "2026-12-23T11:00:00Z", "run_started_at": "2026-12-23T11:00:00Z", "html_url": format!("https://x/{sha}")})
    }

    fn good(sha: &str) -> Value {
        run(sha, cache_workflow(), "completed", "success")
    }

    fn state(runs: &[Value], matches: bool) -> CacheState {
        cache_state("tip", runs, matches).0
    }

    #[test]
    fn the_cache_has_the_last_word() {
        assert_eq!(state(&[], true), CacheState::Ready);
        assert_eq!(state(&[good("old")], false), CacheState::Waiting);
        // The nightly rebuild of a commit that is already there.
        assert_eq!(
            state(
                &[run("tip", cache_workflow(), "queued", ""), good("tip")],
                true
            ),
            CacheState::Ready
        );
    }

    #[test]
    fn same_lock_but_new_packages() {
        assert_eq!(
            state(
                &[run("tip", cache_workflow(), "in_progress", ""), good("old")],
                true
            ),
            CacheState::Building
        );
        assert_eq!(
            state(
                &[
                    run("tip", cache_workflow(), "completed", "failure"),
                    good("old")
                ],
                true
            ),
            CacheState::Failed
        );
    }

    #[test]
    fn the_nightly_run_builds_the_commit_it_makes() {
        assert_eq!(
            state(&[run("old", update_workflow(), "in_progress", "")], false),
            CacheState::Building
        );
        assert_eq!(
            state(
                &[run("old", update_workflow(), "completed", "failure")],
                false
            ),
            CacheState::Failed
        );
    }

    #[test]
    fn nights() {
        let (bad, fine) = (
            run("a", update_workflow(), "completed", "failure"),
            run("b", update_workflow(), "completed", "success"),
        );
        assert_eq!(
            count_failed_nights(&[
                good("c"),
                bad.clone(),
                good("c"),
                bad.clone(),
                fine,
                bad.clone()
            ]),
            (2, "https://x/a".into())
        );
        assert_eq!(
            count_failed_nights(&[run("d", update_workflow(), "queued", ""), bad]),
            (0, String::new())
        );
        assert_eq!(count_failed_nights(&[]), (0, String::new()));
    }

    fn lock(day: u64) -> Value {
        json!({"root": "root", "nodes": {"root": {"inputs": {"nixpkgs": "nixpkgs_2", "own": ["nixpkgs"]}},
            "nixpkgs_2": {"locked": {"lastModified": day * 86400, "narHash": day.to_string()}}}})
    }

    struct Fake {
        runs: Vec<Value>,
        cached: Option<&'static str>,
        has_cache: bool,
        commits: Vec<&'static str>,
        error: Option<Error>,
    }

    impl Default for Fake {
        fn default() -> Self {
            Self {
                runs: vec![],
                cached: None,
                has_cache: true,
                commits: vec!["old", "mid", "new"],
                error: None,
            }
        }
    }

    impl Api for Fake {
        fn json(&self, url: &str) -> Result<Value> {
            assert!(url.contains("/repos/me/conf/"));
            if let Some(error) = &self.error {
                return Err(error.clone());
            }
            if url.contains("/actions/") {
                return Ok(json!({"workflow_runs": self.runs}));
            }
            let commit = |sha: &&str| json!({"sha": sha, "commit": {"committer": {"date": "2026-12-01T00:00:00Z"}, "message": format!("{sha}\n\nbody")}});
            Ok(
                json!({"behind_by": 0, "commits": self.commits.iter().map(commit).collect::<Vec<_>>()}),
            )
        }

        fn file(&self, _name: &str, sha: &str, path: &str) -> Result<Vec<u8>> {
            let day = if sha == "new" { 3 } else { 2 };
            let content = if path == "flake.lock" {
                lock(day)
            } else {
                json!({"codex": {"version": "2.0"}, "claude": {"version": "8.0"}, "chatgpt": {"version": "2.0"}})
            };
            Ok(content.to_string().into_bytes())
        }

        fn published(&self) -> Option<String> {
            self.cached
                .map(|sha| lock_digest(&self.file("", sha, "flake.lock").unwrap()))
        }

        fn has_cache(&self) -> bool {
            self.has_cache
        }
    }

    fn checkout() -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        for words in [
            &["init", "-q"][..],
            &["remote", "add", "origin", "git@github.com:me/conf.git"],
        ] {
            assert!(process::git(folder.path(), words).unwrap().success());
        }
        std::fs::write(folder.path().join("flake.lock"), lock(1).to_string()).unwrap();
        std::fs::create_dir(folder.path().join("shared")).unwrap();
        std::fs::write(folder.path().join(registry::shared_pins()), r#"{"codex": {"version": "1.0"}, "claude": {"version": "9.0"}, "chatgpt": {"version": "1.0"}}"#).unwrap();
        folder
    }

    fn found(source: &Fake, prefetched: Option<&str>) -> GithubStatus {
        fetch_from(source, checkout().path(), prefetched, "head").unwrap()
    }

    #[test]
    fn without_a_cache_there_is_just_a_newer_version() {
        let state = found(
            &Fake {
                has_cache: false,
                ..Fake::default()
            },
            None,
        );
        assert_eq!(
            (state.cache, state.tip.as_deref(), &state.ready),
            (CacheState::Uncached, Some("new"), &None)
        );
        assert!(describe_status(&state).0.contains("newer version"));
    }

    #[test]
    fn a_checkout_that_is_not_on_github() {
        let folder = checkout();
        assert_eq!(repo_name(folder.path()).unwrap(), "me/conf");
        process::git(folder.path(), &["remote", "remove", "origin"]).unwrap();
        assert!(
            repo_name(folder.path())
                .unwrap_err()
                .to_string()
                .contains("no GitHub address")
        );
    }

    #[test]
    fn newest_is_cached() {
        let state = found(
            &Fake {
                cached: Some("new"),
                ..Fake::default()
            },
            None,
        );
        assert_eq!(
            (state.cache, state.ready.as_deref()),
            (CacheState::Ready, Some("new"))
        );
        assert_eq!(
            state
                .commits
                .iter()
                .map(|commit| commit.title.as_str())
                .collect::<Vec<_>>(),
            ["new", "mid", "old"]
        );
        // Codex has its own button.
        let changes: Vec<_> = state
            .changes
            .iter()
            .map(|change| [change.name.as_str(), &change.old, &change.new])
            .collect();
        assert_eq!(
            changes,
            [
                ["NixOS packages", "1970-01-02", "1970-01-04"],
                ["ChatGPT", "1.0", "2.0"]
            ]
        );
    }

    #[test]
    fn an_older_commit_is_offered_meanwhile() {
        let runs = vec![run("mid", update_workflow(), "in_progress", "")];
        let state = found(
            &Fake {
                runs: runs.clone(),
                cached: Some("mid"),
                ..Fake::default()
            },
            Some("old"),
        );
        assert_eq!(
            (
                state.cache,
                state.ready.as_deref(),
                state.changes[0].new.as_str()
            ),
            (CacheState::Building, Some("mid"), "1970-01-03")
        );
        assert!(state.since > 0);
        assert_eq!(
            found(
                &Fake {
                    runs: runs.clone(),
                    ..Fake::default()
                },
                Some("old")
            )
            .ready
            .as_deref(),
            Some("old")
        );
        assert_eq!(
            found(
                &Fake {
                    runs,
                    ..Fake::default()
                },
                None
            )
            .ready,
            None
        );
    }

    #[test]
    fn nothing_new_and_no_answer() {
        assert_eq!(
            found(
                &Fake {
                    commits: vec![],
                    ..Fake::default()
                },
                None
            )
            .tip,
            None
        );
        let limit = Error::Status {
            code: 403,
            message: "limit".into(),
        };
        assert_eq!(
            fetch_from(
                &Fake {
                    error: Some(limit.clone()),
                    ..Fake::default()
                },
                checkout().path(),
                None,
                ""
            ),
            Err(limit)
        );
    }

    #[test]
    fn kept_for_the_same_commit() {
        let (folder, state) = (tempfile::tempdir().unwrap(), found(&Fake::default(), None));
        cache::save(folder.path(), "github", &state, &cache_key("", Some("p")));
        assert_eq!(
            load(folder.path(), folder.path(), Some("p")).unwrap().0,
            state
        );
        assert!(load(folder.path(), folder.path(), Some("other")).is_none());
        let mut newer = serde_json::to_value(&state).unwrap();
        newer["field of a newer version"] = json!(1);
        cache::save(folder.path(), "github", &newer, &cache_key("", Some("p")));
        assert!(load(folder.path(), folder.path(), Some("p")).is_none());
    }
}
