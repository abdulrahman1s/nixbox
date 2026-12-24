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
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::apps::registry::shared;
use crate::apps::release::{SourceError, to_hex};
use crate::apps::version::is_newer;
use crate::apps::{registry, release};
use crate::changes::history;
use crate::config::settings::{SETTINGS, System};
use crate::nix::hash::Hasher;
use crate::nix::nixcache;
use crate::util::text::{captures, group, regex, s, start};
use crate::util::{cache, http, json as js, process};

const API: &str = "https://api.github.com/repos";
/// Commits to compare with the cache.
const LOCKS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cached {
    Ready,
    Building,
    Failed,
    Waiting,
    /// There is no cache to ask.
    Uncached,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Commit {
    pub sha: String,
    pub date: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub name: String,
    pub old: String,
    pub new: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    /// Not in the checkout yet, newest first.
    pub commits: Vec<Commit>,
    /// GitHub's newest commit, None when we have it.
    pub tip: Option<String>,
    /// Of the newest commit.
    pub cache: Cached,
    /// When its build started.
    pub since: i64,
    /// Web page of that build.
    pub run: String,
    /// The newest commit that needs no compiling.
    pub ready: Option<String>,
    /// Inputs and app pins, up to `ready` or else `tip`.
    pub changes: Vec<Change>,
    /// Nightly updates that failed in a row.
    pub failures: usize,
    /// Web page of the last one.
    pub failure: String,
    /// The checkout has commits GitHub lacks.
    pub unpushed: bool,
    /// Of the newest commit's lock file.
    pub digest: String,
}

impl State {
    fn nothing_new() -> Self {
        State {
            commits: Vec::new(),
            tip: None,
            cache: Cached::Waiting,
            since: 0,
            run: String::new(),
            ready: None,
            changes: Vec::new(),
            failures: 0,
            failure: String::new(),
            unpushed: false,
            digest: String::new(),
        }
    }
}

type Result<T> = std::result::Result<T, SourceError>;

fn set(text: Option<&String>) -> Option<&str> {
    text.map(String::as_str).filter(|text| !text.is_empty())
}

fn options() -> Option<&'static System> {
    SETTINGS.system.as_ref()
}

pub fn branch() -> &'static str {
    options().and_then(|options| set(options.branch.as_ref())).unwrap_or("main")
}

fn cache_run() -> Option<&'static str> {
    options().and_then(|options| set(options.cache_workflow.as_ref()))
}

fn update_run() -> Option<&'static str> {
    options().and_then(|options| set(options.update_workflow.as_ref()))
}

/// CI's own cache.
fn own_cache() -> Option<&'static str> {
    options().and_then(|options| set(options.cache.as_ref())).map(|address| address.trim_end_matches('/'))
}

/// The configuration's owner/name on GitHub.
pub fn repo_name(repo: &Path) -> Result<String> {
    if let Some(name) = options().and_then(|options| set(options.repo.as_ref())) {
        return Ok(name.into());
    }
    let url = process::git(repo, &["remote", "get-url", "origin"]).map_or(String::new(), |done| done.out);
    let found = captures(regex!(r"github\.com[:/]([\w.-]+/[\w.-]+?)(?:\.git)?\s*$"), &url);
    let found = found.ok_or_else(|| SourceError::new("your configuration has no GitHub address; set programs.nixbox.system.repo"))?;
    Ok(group(&found, 1).into())
}

/// Where the answers come from.
trait Source {
    fn json(&self, url: &str) -> Result<Value>;
    fn file(&self, name: &str, sha: &str, path: &str) -> Result<Vec<u8>>;
    /// The digest of the lock file whose system is completely in the cache.
    fn published(&self) -> Option<String>;
    fn has_cache(&self) -> bool;
}

struct GitHub;

impl Source for GitHub {
    fn json(&self, url: &str) -> Result<Value> {
        release::fetch_json(url)
    }

    fn file(&self, name: &str, sha: &str, path: &str) -> Result<Vec<u8>> {
        release::fetch(&format!("https://raw.githubusercontent.com/{name}/{sha}/{path}"))
    }

    fn published(&self) -> Option<String> {
        let (wanted, place) = (own_cache()?, options().and_then(|options| set(options.cache_digest.as_ref()))?);
        let (address, headers) = nixcache::caches().into_iter().find(|(address, _)| address == wanted)?;
        let answer = String::from_utf8(http::read(&format!("{address}/{place}"), &headers, None).ok()?).ok()?;
        Some(start(answer.trim(), 200).into())
    }

    fn has_cache(&self) -> bool {
        own_cache().is_some()
    }
}

fn digest(lock: &[u8]) -> String {
    let mut hasher = Hasher::named("sha256").expect("a known algorithm");
    hasher.update(lock);
    to_hex(&hasher.digest())
}

fn seconds(stamp: &str) -> i64 {
    glib::DateTime::from_iso8601(stamp, None).map_or(0, |time| time.to_unix())
}

fn is_of(run: &Value, workflow: Option<&str>) -> bool {
    let path = js::text(run, "path").split('@').next().unwrap_or_default();
    workflow.is_some_and(|file| path.rsplit('/').next() == Some(file) && path.contains('/'))
}

/// The state of the newest commit, and the run that says so. `runs` newest
/// first; `matches`: the cache was filled from the same lock file.
fn cache_state<'a>(tip: &str, runs: &'a [Value], matches: bool) -> (Cached, Option<&'a Value>) {
    let building: Vec<&Value> = runs.iter().filter(|run| is_of(run, cache_run()) || is_of(run, update_run())).collect();
    let mut own = building.iter().filter(|run| js::text(run, "head_sha") == tip && is_of(run, cache_run())).peekable();
    // A commit can change packages without changing the lock file.
    if matches && (own.peek().is_none() || own.any(|run| js::text(run, "conclusion") == "success")) {
        return (Cached::Ready, None);
    }
    // Whatever commit started it, a run builds the newest one.
    let active = building.iter().filter(|run| js::text(run, "status") != "completed");
    if let Some(run) = active.min_by_key(|run| (js::text(run, "status") != "in_progress", js::text(run, "created_at"))) {
        return (Cached::Building, Some(run));
    }
    match building.first() {
        Some(run) if !["success", "cancelled", "skipped"].contains(&js::text(run, "conclusion")) => (Cached::Failed, Some(run)),
        last => (Cached::Waiting, last.copied()),
    }
}

/// How many nightly updates failed in a row, and the page of the last one.
fn failed_nights(runs: &[Value]) -> (usize, String) {
    let nights: Vec<&Value> = runs.iter().filter(|run| is_of(run, update_run())).collect();
    // One that runs now is a new attempt.
    let failed = nights.iter().take_while(|run| js::text(run, "conclusion") == "failure").count();
    (failed, if failed > 0 { js::text(nights[0], "html_url").into() } else { String::new() })
}

/// The locked nodes of the inputs the flake names itself.
fn locked(lock: &Value) -> Map<String, Value> {
    let nodes = &lock["nodes"];
    let named = nodes[js::text(lock, "root")]["inputs"].as_object();
    named.into_iter().flatten().filter_map(|(name, node)| Some((name.clone(), nodes.get(node.as_str()?)?.get("locked")?.clone()))).collect()
}

fn lock_changes(ours: &Value, theirs: &Value) -> Vec<Change> {
    let shown = |node: &Value| match node["lastModified"].as_i64().and_then(|time| glib::DateTime::from_unix_utc(time).ok()) {
        Some(time) => time.format("%Y-%m-%d").map_or(String::new(), Into::into),
        None => start(node["rev"].as_str().unwrap_or("?"), 7).into(),
    };
    let before = locked(ours);
    let changed = locked(theirs).into_iter().filter_map(|(name, new)| {
        let old = before.get(&name).filter(|old| old["narHash"] != new["narHash"])?;
        Some(Change { old: shown(old), new: shown(&new), name: if name == "nixpkgs" { "NixOS packages".into() } else { name } })
    });
    let mut changes: Vec<Change> = changed.collect();
    changes.sort_by_key(|change| (change.name != "NixOS packages", change.name.to_lowercase()));
    changes
}

/// Only of apps without their own Update button; a system update leaves the
/// others alone (system.rs).
fn pin_changes(ours: &Value, theirs: &Value) -> Vec<Change> {
    let changed = theirs.as_object().into_iter().flatten().filter_map(|(id, pin)| {
        let (app, old, new) = (registry::by_id(id), js::text(ours.get(id)?, "version"), js::text(pin, "version"));
        if app.as_ref().is_some_and(|app| !app.hidden) || !is_newer(new, old) {
            return None;
        }
        Some(Change { name: app.map_or_else(|| id.clone(), |app| app.name.clone()), old: old.into(), new: new.into() })
    });
    changed.collect()
}

fn head(repo: &Path) -> String {
    process::git(repo, &["rev-parse", "HEAD"]).map_or(String::new(), |done| done.out.trim().to_owned())
}

fn cache_key(head: &str, prefetched: Option<&str>) -> Value {
    json!([head, prefetched])
}

/// The State of the last time, and when that was.
pub fn remembered(state: &Path, repo: &Path, prefetched: Option<&str>) -> Option<(State, f64)> {
    cache::load(state, "github", &cache_key(&head(repo), prefetched))
}

/// The State. Fails when GitHub cannot be asked.
pub fn load(state: &Path, repo: &Path, prefetched: Option<&str>) -> Result<State> {
    let head = head(repo);
    let found = load_from(&GitHub, repo, prefetched, &head)?;
    cache::save(state, "github", &found, &cache_key(&head, prefetched));
    Ok(found)
}

fn here(file: &Path) -> Value {
    std::fs::read(file).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default()
}

fn load_from(source: &dyn Source, repo: &Path, prefetched: Option<&str>, head: &str) -> Result<State> {
    let name = repo_name(repo)?;
    let list = |value: &Value, name: &str| value[name].as_array().cloned().unwrap_or_default();
    let (mut found, unpushed) = match source.json(&format!("{API}/{name}/compare/{head}...{}?per_page=100", branch())) {
        Ok(compared) => (list(&compared, "commits"), compared["behind_by"].as_u64().unwrap_or(0) > 0),
        // GitHub does not know the checkout's commit.
        Err(error) if error.status == Some(404) => {
            let mut all = source.json(&format!("{API}/{name}/commits?sha={}&per_page=30", branch()))?.as_array().cloned().unwrap_or_default();
            all.reverse();
            (all, true)
        }
        Err(error) => return Err(error),
    };
    found.reverse();
    let commit = |entry: &Value| Commit {
        sha: js::text(entry, "sha").into(),
        date: start(js::text(&entry["commit"]["committer"], "date"), 10).into(),
        title: js::text(&entry["commit"], "message").split('\n').next().unwrap_or_default().into(),
    };
    let commits: Vec<Commit> = found.iter().map(commit).collect();
    let runs = list(&source.json(&format!("{API}/{name}/actions/runs?branch={}&per_page=40", branch()))?, "workflow_runs");
    let (failures, failure) = failed_nights(&runs);
    let Some(tip) = commits.first().map(|commit| commit.sha.clone()) else { return Ok(State { failures, failure, unpushed, ..State::nothing_new() }) };

    let cached = source.published();
    let lock = source.file(&name, &tip, "flake.lock")?;
    let digest_of = digest(&lock);
    let (mut state, mut run) = if source.has_cache() { cache_state(&tip, &runs, cached.as_ref() == Some(&digest_of)) } else { (Cached::Uncached, None) };
    if Some(tip.as_str()) == prefetched {
        (state, run) = (Cached::Ready, None);
    }
    // Until CI is done, an older commit may still be ready: the one the cache
    // was filled from, or the one the background job already downloaded.
    let mut ready = (state == Cached::Ready).then(|| tip.clone());
    for (number, commit) in commits.iter().enumerate() {
        if ready.is_some() {
            break;
        }
        let in_cache = || Ok::<_, SourceError>(cached == Some(digest(&source.file(&name, &commit.sha, "flake.lock")?)));
        if Some(commit.sha.as_str()) == prefetched || cached.is_some() && 0 < number && number < LOCKS && in_cache()? {
            ready = Some(commit.sha.clone());
        }
    }
    let chosen = ready.as_ref().unwrap_or(&tip);
    let read = |path: &str| match source.file(&name, chosen, path) {
        Ok(text) => release::parsed(path, &text),
        Err(error) if error.status == Some(404) => Ok(Value::Null), // a file that is not on GitHub yet
        Err(error) => Err(error),
    };
    let theirs = if *chosen == tip { release::parsed("flake.lock", &lock)? } else { read("flake.lock")? };
    let mut changes = lock_changes(&here(&repo.join("flake.lock")), &theirs);
    changes.extend(pin_changes(&here(&repo.join(shared())), &read(shared())?));
    Ok(State {
        cache: state,
        since: run.map_or(0, |run| seconds(js::text(run, "run_started_at"))),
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

/// A title and a text about the newest commit.
pub fn describe(state: &State) -> (&'static str, String) {
    if state.tip.is_none() {
        return ("Your configuration has everything from GitHub", String::new());
    }
    let new = format!("{} new commit{}", state.commits.len(), s(state.commits.len()));
    let minutes = ((history::now() as i64 - state.since) / 60).max(0);
    let started = if minutes >= 60 { format!("{} h {}", minutes / 60, minutes % 60) } else { minutes.to_string() };
    match state.cache {
        Cached::Ready => ("The newest version is built and in your cache", format!("{new}. Almost nothing has to be compiled here.")),
        Cached::Building => ("GitHub is building the newest version", format!("{new}, started {started} min ago. Once it is done, your computer only downloads it.")),
        Cached::Failed => ("GitHub could not build the newest version", format!("{new}. Updating to it now may fail, or compile a lot here.")),
        Cached::Waiting => ("GitHub has not built the newest version yet", format!("{new}. Updating to it now may compile a lot here.")),
        Cached::Uncached => ("A newer version is on GitHub", format!("{new}.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::process::git;

    fn run(sha: &str, file: Option<&str>, status: &str, conclusion: &str) -> Value {
        json!({"head_sha": sha, "path": format!(".github/workflows/{}", file.unwrap()), "status": status,
            "conclusion": if status == "completed" { json!(conclusion) } else { Value::Null },
            "created_at": "2026-12-23T11:00:00Z", "run_started_at": "2026-12-23T11:00:00Z", "html_url": format!("https://x/{sha}")})
    }

    fn good(sha: &str) -> Value {
        run(sha, cache_run(), "completed", "success")
    }

    fn state(runs: &[Value], matches: bool) -> Cached {
        cache_state("tip", runs, matches).0
    }

    #[test]
    fn the_cache_has_the_last_word() {
        assert_eq!(state(&[], true), Cached::Ready);
        assert_eq!(state(&[good("old")], false), Cached::Waiting);
        // The nightly rebuild of a commit that is already there.
        assert_eq!(state(&[run("tip", cache_run(), "queued", ""), good("tip")], true), Cached::Ready);
    }

    #[test]
    fn same_lock_but_new_packages() {
        assert_eq!(state(&[run("tip", cache_run(), "in_progress", ""), good("old")], true), Cached::Building);
        assert_eq!(state(&[run("tip", cache_run(), "completed", "failure"), good("old")], true), Cached::Failed);
    }

    #[test]
    fn the_nightly_run_builds_the_commit_it_makes() {
        assert_eq!(state(&[run("old", update_run(), "in_progress", "")], false), Cached::Building);
        assert_eq!(state(&[run("old", update_run(), "completed", "failure")], false), Cached::Failed);
    }

    #[test]
    fn nights() {
        let (bad, fine) = (run("a", update_run(), "completed", "failure"), run("b", update_run(), "completed", "success"));
        assert_eq!(failed_nights(&[good("c"), bad.clone(), good("c"), bad.clone(), fine, bad.clone()]), (2, "https://x/a".into()));
        assert_eq!(failed_nights(&[run("d", update_run(), "queued", ""), bad]), (0, String::new()));
        assert_eq!(failed_nights(&[]), (0, String::new()));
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
        error: Option<SourceError>,
    }

    impl Default for Fake {
        fn default() -> Self {
            Fake { runs: vec![], cached: None, has_cache: true, commits: vec!["old", "mid", "new"], error: None }
        }
    }

    impl Source for Fake {
        fn json(&self, url: &str) -> Result<Value> {
            assert!(url.contains("/repos/me/conf/"));
            if let Some(error) = &self.error {
                return Err(error.clone());
            }
            if url.contains("/actions/") {
                return Ok(json!({"workflow_runs": self.runs}));
            }
            let commit = |sha: &&str| json!({"sha": sha, "commit": {"committer": {"date": "2026-12-01T00:00:00Z"}, "message": format!("{sha}\n\nbody")}});
            Ok(json!({"behind_by": 0, "commits": self.commits.iter().map(commit).collect::<Vec<_>>()}))
        }

        fn file(&self, _name: &str, sha: &str, path: &str) -> Result<Vec<u8>> {
            let day = if sha == "new" { 3 } else { 2 };
            let content = if path == "flake.lock" { lock(day) } else { json!({"codex": {"version": "2.0"}, "claude": {"version": "8.0"}, "chatgpt": {"version": "2.0"}}) };
            Ok(content.to_string().into_bytes())
        }

        fn published(&self) -> Option<String> {
            self.cached.map(|sha| digest(&self.file("", sha, "flake.lock").unwrap()))
        }

        fn has_cache(&self) -> bool {
            self.has_cache
        }
    }

    fn checkout() -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        for words in [&["init", "-q"][..], &["remote", "add", "origin", "git@github.com:me/conf.git"]] {
            assert!(git(folder.path(), words).unwrap().worked());
        }
        std::fs::write(folder.path().join("flake.lock"), lock(1).to_string()).unwrap();
        std::fs::create_dir(folder.path().join("shared")).unwrap();
        std::fs::write(folder.path().join(shared()), r#"{"codex": {"version": "1.0"}, "claude": {"version": "9.0"}, "chatgpt": {"version": "1.0"}}"#).unwrap();
        folder
    }

    fn found(source: &Fake, prefetched: Option<&str>) -> State {
        load_from(source, checkout().path(), prefetched, "head").unwrap()
    }

    #[test]
    fn without_a_cache_there_is_just_a_newer_version() {
        let state = found(&Fake { has_cache: false, ..Fake::default() }, None);
        assert_eq!((state.cache, state.tip.as_deref(), &state.ready), (Cached::Uncached, Some("new"), &None));
        assert!(describe(&state).0.contains("newer version"));
    }

    #[test]
    fn a_checkout_that_is_not_on_github() {
        let folder = checkout();
        assert_eq!(repo_name(folder.path()).unwrap(), "me/conf");
        git(folder.path(), &["remote", "remove", "origin"]).unwrap();
        assert!(repo_name(folder.path()).unwrap_err().message.contains("no GitHub address"));
    }

    #[test]
    fn newest_is_cached() {
        let state = found(&Fake { cached: Some("new"), ..Fake::default() }, None);
        assert_eq!((state.cache, state.ready.as_deref()), (Cached::Ready, Some("new")));
        assert_eq!(state.commits.iter().map(|commit| commit.title.as_str()).collect::<Vec<_>>(), ["new", "mid", "old"]);
        // Codex has its own button.
        let changes: Vec<_> = state.changes.iter().map(|change| [change.name.as_str(), &change.old, &change.new]).collect();
        assert_eq!(changes, [["NixOS packages", "1970-01-02", "1970-01-04"], ["ChatGPT", "1.0", "2.0"]]);
    }

    #[test]
    fn an_older_commit_is_offered_meanwhile() {
        let runs = vec![run("mid", update_run(), "in_progress", "")];
        let state = found(&Fake { runs: runs.clone(), cached: Some("mid"), ..Fake::default() }, Some("old"));
        assert_eq!((state.cache, state.ready.as_deref(), state.changes[0].new.as_str()), (Cached::Building, Some("mid"), "1970-01-03"));
        assert!(state.since > 0);
        assert_eq!(found(&Fake { runs: runs.clone(), ..Fake::default() }, Some("old")).ready.as_deref(), Some("old"));
        assert_eq!(found(&Fake { runs, ..Fake::default() }, None).ready, None);
    }

    #[test]
    fn nothing_new_and_no_answer() {
        assert_eq!(found(&Fake { commits: vec![], ..Fake::default() }, None).tip, None);
        let limit = SourceError { message: "limit".into(), status: Some(403) };
        assert_eq!(load_from(&Fake { error: Some(limit.clone()), ..Fake::default() }, checkout().path(), None, ""), Err(limit));
    }

    #[test]
    fn kept_for_the_same_commit() {
        let (folder, state) = (tempfile::tempdir().unwrap(), found(&Fake::default(), None));
        cache::save(folder.path(), "github", &state, &cache_key("", Some("p")));
        assert_eq!(remembered(folder.path(), folder.path(), Some("p")).unwrap().0, state);
        assert!(remembered(folder.path(), folder.path(), Some("other")).is_none());
        let mut newer = serde_json::to_value(&state).unwrap();
        newer["field of a newer version"] = json!(1);
        cache::save(folder.path(), "github", &newer, &cache_key("", Some("p")));
        assert!(remembered(folder.path(), folder.path(), Some("p")).is_none());
    }
}
