//! Working out what a system update changes, step by step.
//!
//! Nix does this in one silent command that can take minutes: it downloads the
//! package sources, reads the configuration, and asks the caches what they
//! have. Its machine-readable log tells which of these it is doing.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::changes::updater::Updater;
use crate::config::paths::SYSTEM_ATTR;
use crate::structures::{Event, Step};
use crate::utils::{
    Result, cache, capture_output, http, join_some, json as js, lock, process, regex, thousands,
};

// The kinds of activities and results in Nix's internal-json log.
pub const TRANSFER: u64 = 101;

pub const BUILDS: u64 = 104;

pub const BUILD: u64 = 105;

pub const QUERY: u64 = 109;

/// Results.
pub const LOG_LINE: u64 = 101;

pub const PROGRESS: u64 = 105;

/// One event of Nix's internal-json log, or None for other text.
pub fn parse_log_line(line: &str) -> Option<Value> {
    Some(serde_json::from_str(line.strip_prefix("@nix ")?).unwrap_or_default())
}

pub fn strip_ansi(text: &str) -> String {
    regex!(r"\x1b\[[0-9;]*m").replace_all(text, "").into_owned()
}

/// Whether a message is an error, or something as important.
pub fn is_important(event: &Value) -> bool {
    event["level"].as_u64().unwrap_or(9) <= 1
}

pub type Report<'a> = &'a (dyn Fn(Step, f64, String) + Sync);

/// What the last evaluation took, to guess how far this one is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct EvaluationSize {
    files: usize,
    packages: usize,
}

/// Follows the evaluation.
struct EvaluationReader<'a> {
    report: Report<'a>,
    usual: EvaluationSize,
    asking: bool,
    text: Vec<String>,
    files: usize,
    asked: HashSet<String>,
}

impl<'a> EvaluationReader<'a> {
    fn new(report: Report<'a>, usual: EvaluationSize) -> Self {
        EvaluationReader {
            report,
            usual,
            asking: false,
            text: Vec::new(),
            files: 0,
            asked: HashSet::new(),
        }
    }

    fn line(&mut self, line: String) {
        let Some(found) = parse_log_line(&line) else {
            self.text.push(line);
            return;
        };
        match js::text(&found, "action") {
            "msg" => {
                let text = js::text(&found, "msg");
                if text.starts_with("evaluating file ") {
                    self.files += 1;
                    self.tell(
                        self.files,
                        self.usual.files,
                        format!("{} files read", thousands(self.files as u64)),
                    );
                } else if is_important(&found) {
                    self.text.push(strip_ansi(text));
                }
            }
            "start" if js::text(&found, "text").starts_with("querying info about missing") => {
                self.asking = true;
                self.tell(0, 1, String::new());
            }
            "start" if self.asking && found["type"] == QUERY => {
                self.asked
                    .insert(found["fields"][0].as_str().unwrap_or_default().to_owned());
                self.tell(
                    self.asked.len(),
                    self.usual.packages,
                    format!("{} packages checked", thousands(self.asked.len() as u64)),
                );
            }
            _ => (),
        }
    }

    fn tell(&self, done: usize, expected: usize, text: String) {
        // Last time's number is only a guide, so the end stays open.
        (self.report)(
            if self.asking { Step::Ask } else { Step::Read },
            (done as f64 / expected.max(1) as f64).min(0.98),
            text,
        );
    }
}

/// {name: address} of the inputs the flake names itself, as far as they can be
/// downloaded apart from the evaluation.
pub fn parse_inputs(lock: &Value) -> Vec<(String, String)> {
    let nodes = &lock["nodes"];
    let named = nodes[js::text(lock, "root")]["inputs"].as_object();
    let address = |(name, node): (&String, &Value)| {
        let locked = nodes.get(node.as_str()?)?.get("locked")?;
        let field = |name| locked.get(name).and_then(Value::as_str);
        if field("type") != Some("github") || field("dir").is_some_and(|dir| !dir.is_empty()) {
            return None;
        }
        Some((
            name.clone(),
            format!(
                "github:{}/{}/{}?narHash={}",
                field("owner")?,
                field("repo")?,
                field("rev")?,
                http::encode(field("narHash")?)
            ),
        ))
    };
    named.into_iter().flatten().filter_map(address).collect()
}

#[derive(Default)]
struct SourceProgress {
    /// By input and transfer.
    bytes: HashMap<(String, u64), u64>,
    busy: Vec<String>,
    done: usize,
}

/// Download the package sources side by side. The evaluation would get them one
/// after another; it still does for any that fails here.
pub fn fetch_sources(updater: &Updater, wanted: &[(String, String)], report: Report) -> Result<()> {
    let command = |address: &str| {
        let mut command = Command::new("nix");
        command.args([
            "flake",
            "prefetch",
            address,
            "--extra-experimental-features",
            "nix-command flakes",
            "--log-format",
            "internal-json",
            "-v",
        ]);
        command
    };
    fetch_sources_with(updater, wanted, report, &command)
}

fn fetch_sources_with(
    updater: &Updater,
    wanted: &[(String, String)],
    report: Report,
    command: &(dyn Fn(&str) -> Command + Sync),
) -> Result<()> {
    let fetching = Mutex::new(SourceProgress::default());
    let tell = || {
        let (size, busy, done) = {
            let now = lock(&fetching);
            (now.bytes.values().sum::<u64>(), now.busy.clone(), now.done)
        };
        let mut parts = vec![format!("{done} of {}", wanted.len())];
        if size >= 100_000 {
            parts.push(format!("{:.1} MB", size as f64 / 1e6));
        }
        if !busy.is_empty() {
            parts.push(join_some(&busy, 2));
        }
        report(
            Step::Sources,
            done as f64 / wanted.len().max(1) as f64,
            parts.join(" · "),
        );
    };
    process::parallel_map(wanted, 6, |(name, address)| {
        lock(&fetching).busy.push(name.clone());
        let mut command = command(address);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        if let Ok((mut child, _)) = updater.start(&mut command) {
            let mut transfers = HashSet::new();
            for found in child
                .stderr
                .take()
                .into_iter()
                .flat_map(process::lines)
                .filter_map(|line| parse_log_line(&line))
            {
                let id = found["id"].as_u64().unwrap_or_default();
                match js::text(&found, "action") {
                    "start" if found["type"] == TRANSFER => drop(transfers.insert(id)),
                    "result" if found["type"] == PROGRESS && transfers.contains(&id) => {
                        lock(&fetching)
                            .bytes
                            .insert((name.clone(), id), found["fields"][0].as_u64().unwrap_or(0));
                        tell();
                    }
                    _ => (),
                }
            }
            let _ = child.wait();
        }
        {
            let mut now = lock(&fetching);
            now.busy.retain(|other| other != name);
            now.done += 1;
        }
        tell();
    });
    updater.check()
}

/// What Nix answered to a dry run.
#[derive(Debug, PartialEq)]
pub struct Evaluation {
    pub worked: bool,
    /// Nix's plan or error.
    pub text: String,
    /// Of the system.
    pub derivation: Option<String>,
}

pub fn evaluate(updater: &Updater, tree: &Path, report: Report) -> Result<Evaluation> {
    let mut command = Command::new("nix");
    command.args([
        "build",
        &format!(".#{}", *SYSTEM_ATTR),
        "--dry-run",
        "--json",
        "--no-link",
        "--no-update-lock-file",
    ]);
    command
        .args(["--log-format", "internal-json", "-v"])
        .current_dir(tree);
    evaluate_with(updater, &mut command, report)
}

fn evaluate_with(updater: &Updater, command: &mut Command, report: Report) -> Result<Evaluation> {
    // Guesses for the first time.
    let usual = cache::load(&updater.state, "evaluation", &Value::Null).map_or(
        EvaluationSize {
            files: 7000,
            packages: 1500,
        },
        |(usual, _)| usual,
    );
    let (output, answer) = capture_output()?;
    command
        .stdin(Stdio::null())
        .stdout(output)
        .stderr(Stdio::piped());
    let (mut child, _) = updater.start(command)?;
    let mut reader = EvaluationReader::new(report, usual);
    for line in child.stderr.take().into_iter().flat_map(process::lines) {
        reader.line(line);
    }
    let worked = process::exit_code(child.wait()?) == 0;
    updater.check()?;
    if worked {
        cache::save(
            &updater.state,
            "evaluation",
            &EvaluationSize {
                files: reader.files,
                packages: reader.asked.len(),
            },
            &Value::Null,
        );
    }
    let answer: Value = serde_json::from_str(&answer()).unwrap_or_default();
    Ok(Evaluation {
        worked,
        text: reader.text.join("\n"),
        derivation: answer[0]["drvPath"]
            .as_str()
            .filter(|_| worked)
            .map(str::to_owned),
    })
}

/// Passes on ten reports a second, and every new step.
#[derive(Default)]
pub struct StepThrottle(Mutex<Option<(Step, Instant)>>);

impl StepThrottle {
    pub fn report(&self, updater: &Updater, step: Step, fraction: f64, text: String) {
        {
            let mut last = lock(&self.0);
            if last.is_some_and(|(before, when)| {
                before == step && when.elapsed() < Duration::from_millis(100)
            }) && fraction < 1.0
            {
                return;
            }
            *last = Some((step, Instant::now()));
        }
        updater.emit(Event::Step(step, fraction, text));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::changes::machine::RealMachine;
    use crate::structures::{STEPS, overall_progress};
    use crate::utils::{Control, Error};

    fn line(event: &Value) -> String {
        format!("@nix {event}")
    }

    fn updater(state: &Path) -> Updater {
        Updater::new(
            state.into(),
            state.into(),
            Control::default(),
            Arc::new(RealMachine),
            Arc::new(|_| ()),
        )
    }

    /// Prints its first argument as errors, the second as output.
    fn saying(errors: &str, output: &str) -> Command {
        let mut command = Command::new("sh");
        command.args([
            "-c",
            "printf '%s\\n' \"$1\" >&2; printf '%s' \"$2\"",
            "sh",
            errors,
            output,
        ]);
        command
    }

    type Seen = Mutex<Vec<(Step, f64, String)>>;

    #[test]
    fn steps_add_up() {
        assert!((STEPS.iter().map(|(_, _, share)| share).sum::<f64>() - 1.0).abs() < 1e-9);
        let values: Vec<f64> = STEPS
            .iter()
            .flat_map(|(step, _, _)| [0.0, 0.5, 2.0].map(|part| overall_progress(*step, part)))
            .collect();
        assert!(values.is_sorted());
    }

    #[test]
    fn reader() {
        let seen = Seen::default();
        let report = |step, fraction, text| lock(&seen).push((step, fraction, text));
        let mut reader = EvaluationReader::new(
            &report,
            EvaluationSize {
                files: 4,
                packages: 2,
            },
        );
        // Source lookups during the evaluation are not the last step.
        reader.line(line(&json!({"action": "start", "type": 109, "fields": ["/nix/store/a", "https://x"], "text": "querying info about 'a'"})));
        for number in 0..6 {
            reader.line(line(
                &json!({"action": "msg", "level": 4, "msg": format!("evaluating file '{number}'")}),
            ));
        }
        let told = lock(&seen).clone();
        assert_eq!(
            (&told[0], told.last().unwrap()),
            (
                &(Step::Read, 0.25, "1 files read".into()),
                &(Step::Read, 0.98, "6 files read".into())
            )
        );
        reader.line(line(
            &json!({"action": "start", "type": 0, "text": "querying info about missing paths"}),
        ));
        for cache in ["https://x", "https://y"] {
            reader.line(line(&json!({"action": "start", "type": 109, "fields": ["/nix/store/a", cache], "text": "querying info"})));
        }
        assert_eq!(
            lock(&seen).last().unwrap(),
            &(Step::Ask, 0.5, "1 packages checked".into())
        );
        for text in [
            line(&json!({"action": "msg", "level": 0, "msg": "\x1b[31merror:\x1b[0m broken"})),
            "plain".into(),
            "@nix {".into(),
        ] {
            reader.line(text);
        }
        assert_eq!(reader.text, ["error: broken", "plain"]);
    }

    #[test]
    fn evaluation() {
        let folder = tempfile::tempdir().unwrap();
        let mut command = saying(
            &line(&json!({"action": "msg", "level": 0, "msg": "this derivation will be built:"})),
            r#"[{"drvPath": "/nix/store/x.drv"}]"#,
        );
        let wanted = Evaluation {
            worked: true,
            text: "this derivation will be built:".into(),
            derivation: Some("/nix/store/x.drv".into()),
        };
        assert_eq!(
            evaluate_with(&updater(folder.path()), &mut command, &|_, _, _| ()).unwrap(),
            wanted
        );
        assert!(cache::load::<EvaluationSize>(folder.path(), "evaluation", &Value::Null).is_some());
    }

    #[test]
    fn inputs_with_an_address() {
        let github = json!({"type": "github", "owner": "o", "repo": "r", "rev": "1", "narHash": "sha256-a+b="});
        let lock = json!({"root": "root", "nodes": {"root": {"inputs": {"a": "n", "b": "m", "c": ["a", "x"]}}, "n": {"locked": github}, "m": {"locked": {"type": "git", "url": "file:///x"}}}});
        assert_eq!(
            parse_inputs(&lock),
            [("a".into(), "github:o/r/1?narHash=sha256-a%2Bb%3D".into())]
        );
        assert!(parse_inputs(&json!({})).is_empty());
    }

    #[test]
    fn sources() {
        let events = [
            json!({"action": "start", "id": 1, "type": 101, "text": "downloading"}),
            json!({"action": "result", "id": 1, "type": 105, "fields": [5_000_000, 0, 0, 0]}),
            json!({"action": "result", "id": 2, "type": 105, "fields": [9, 0, 0, 0]}),
        ];
        let (seen, log, folder) = (
            Seen::default(),
            events.each_ref().map(line).join("\n"),
            tempfile::tempdir().unwrap(),
        );
        let report = |step, fraction, text| lock(&seen).push((step, fraction, text));
        fetch_sources_with(
            &updater(folder.path()),
            &[("nixpkgs".into(), "github:x".into())],
            &report,
            &|_| saying(&log, ""),
        )
        .unwrap();
        assert_eq!(
            *lock(&seen),
            [
                (Step::Sources, 0.0, "0 of 1 · 5.0 MB · nixpkgs".into()),
                (Step::Sources, 1.0, "1 of 1 · 5.0 MB".into())
            ]
        );
    }

    #[test]
    fn cancelled_sources() {
        let folder = tempfile::tempdir().unwrap();
        let (updater, file) = (updater(folder.path()), folder.path().join("ran"));
        updater.cancel();
        let command = |_: &str| {
            let mut command = Command::new("touch");
            command.arg(&file);
            command
        };
        assert_eq!(
            fetch_sources_with(
                &updater,
                &[("a".into(), "b".into())],
                &|_, _, _| (),
                &command
            ),
            Err(Error::Cancelled)
        );
        assert!(!file.exists());
    }
}
