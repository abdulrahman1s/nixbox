//! Cleaning: how far it is, and a way to stop it.

use std::collections::VecDeque;
use std::path::Path;
use std::process::{ChildStdin, Stdio};
use std::sync::Mutex;
use std::time::Instant;

use crate::nix::cleanup::leftovers::empty_folder;
use crate::nix::cleanup::{BIN, Item, What, old_generations};
use crate::nix::generations;
use crate::nix::generations::Place;
use crate::nix::root::{DISMISSED, PKEXEC, REFUSED, ROOT_ENV};
use crate::nix::space::free_space;
use crate::util::files::resolved;
use crate::util::locks::hold;
use crate::util::process;
use crate::util::process::lines;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Password,
    Searching,
    Deleting,
    Folders,
}

struct Going {
    deleted: u64,
    phase: Phase,
    /// When the first package was deleted.
    started: Option<Instant>,
    stopped: bool,
    /// Of the command that cleans.
    input: Option<ChildStdin>,
}

/// A running cleanup: how far it is, and a way to stop it.
pub struct Job {
    /// Packages there are to delete, 0 when that is not known.
    pub total: u64,
    before: u64,
    going: Mutex<Going>,
}

fn free() -> u64 {
    free_space(Path::new("/nix")).unwrap_or(0)
}

impl Job {
    pub fn new(total: u64) -> Self {
        Job { total, before: free(), going: Mutex::new(Going { deleted: 0, phase: Phase::Password, started: None, stopped: false, input: None }) }
    }

    pub fn freed(&self) -> u64 {
        free().saturating_sub(self.before)
    }

    pub fn deleted(&self) -> u64 {
        hold(&self.going).deleted
    }

    pub fn phase(&self) -> Phase {
        hold(&self.going).phase
    }

    pub fn stopped(&self) -> bool {
        hold(&self.going).stopped
    }

    pub fn seconds_left(&self) -> Option<f64> {
        let going = hold(&self.going);
        let time = going.started?.elapsed().as_secs_f64();
        (self.total > 0 && time >= 5.0).then(|| self.total.saturating_sub(going.deleted) as f64 * time / going.deleted as f64)
    }

    fn read(&self, line: &str) {
        let mut going = hold(&self.going);
        if line.starts_with("deleting '") {
            going.started.get_or_insert_with(Instant::now);
            going.deleted += 1;
            going.phase = Phase::Deleting;
        } else if going.phase != Phase::Deleting {
            going.phase = Phase::Searching;
        }
    }

    pub fn stop(&self) {
        let mut going = hold(&self.going);
        going.stopped = true;
        going.input = None;
    }
}

/// The command runs as root, out of this program's reach. Closing its input is
/// what stops it; Nix can be interrupted between two packages.
const STOPPABLE: &str = r#"
exec 3<&0
stoppable() {
  "$@" </dev/null & task=$!
  { read -r _ <&3 || true; kill "$task" 2>/dev/null; } & watcher=$!
  code=0; wait "$task" || code=$?
  kill "$watcher" 2>/dev/null || true
  return "$code"
}

"#;

const COLLECT: &str = r#"
stoppable "$1/nix-store" --gc
"#;

/// Boot entries are rewritten before anything is deleted from the store, so the
/// menu never offers a version that is gone.
const REMOVE_GENERATIONS: &str = r#"
bin=$1; shift
"$bin/nix-env" --profile /nix/var/nix/profiles/system --delete-generations "$@"
/nix/var/nix/profiles/system/bin/switch-to-configuration boot
stoppable "$bin/nix-store" --gc
"#;

/// Runs a script as root; false when the password prompt was closed.
type Runner<'a> = &'a dyn Fn(&Job, &str, &[String]) -> Result<bool, String>;

fn privileged(job: &Job, script: &str, words: &[String]) -> Result<bool, String> {
    let command: Vec<&str> = std::iter::once(PKEXEC).chain(ROOT_ENV).collect();
    run_script(job, &command, BIN, script, words)
}

fn run_script(job: &Job, command: &[&str], bin: &str, script: &str, words: &[String]) -> Result<bool, String> {
    let mut command = process::command(command);
    command.arg(format!("{bin}/bash")).args(["-c", &format!("set -eu{STOPPABLE}{script}"), "clean", bin]).args(words);
    let started = command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn();
    let mut child = started.map_err(|error| format!("Nothing was cleaned, because the password step failed: {error}"))?;
    {
        let mut going = hold(&job.going);
        let input = child.stdin.take();
        going.input = input.filter(|_| !going.stopped);
    }
    let mut last: VecDeque<String> = VecDeque::new();
    for line in child.stderr.take().into_iter().flat_map(lines) {
        job.read(&line);
        last.push_back(line);
        if last.len() > 20 {
            last.pop_front();
        }
    }
    let code = child.wait().map(process::code).map_err(|error| error.to_string())?;
    let text = Vec::from(last).join("\n").trim().to_owned();
    match code {
        DISMISSED => Ok(false),
        _ if job.stopped() => Ok(true),
        0 => Ok(true),
        REFUSED => Err(format!("Nothing was cleaned, because the password step failed: {}", if text.is_empty() { "no reason given" } else { &text })),
        _ => Err(if text.is_empty() { "the command failed".into() } else { text }),
    }
}

/// Clean one item. The bytes that came free, or None when not authorised.
pub fn clean(item: &Item, job: &Job) -> Result<Option<u64>, String> {
    clean_with(item, job, &Place::default(), &privileged)
}

fn clean_with(item: &Item, job: &Job, place: &Place, run: Runner) -> Result<Option<u64>, String> {
    // Exactly the versions shown, as long as they are still unused.
    let free: Vec<u32> = match item.what {
        What::Versions => generations::listed(place).iter().filter(|generation| generation.free()).map(|generation| generation.number).collect(),
        What::Generations => old_generations(place),
        What::Holding => {
            let used = place.used();
            place.versions().into_iter().filter(|(_, link)| !used.contains(&resolved(link))).map(|(number, _)| number).collect()
        }
        _ => Vec::new(),
    };
    let still: Vec<String> = item.versions.iter().filter(|number| free.contains(number)).map(u32::to_string).collect();
    let done = match item.what {
        What::Versions if still.is_empty() => return Err("These generations are in use or already gone. Nothing was deleted.".into()),
        What::Versions | What::Generations | What::Holding if !still.is_empty() => run(job, REMOVE_GENERATIONS, &still)?,
        // The space of a removed app can be held by nothing but the store.
        What::Store | What::Holding => run(job, COLLECT, &[])?,
        What::Versions | What::Generations => true,
        What::NixCache | What::Dev | What::Own => {
            hold(&job.going).phase = Phase::Folders;
            for folder in &item.folders {
                empty_folder(folder).map_err(|error| format!("{}: {error}", folder.display()))?;
            }
            true
        }
    };
    Ok(done.then(|| job.freed()))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::fs::symlink;
    use std::time::Duration;

    use super::*;
    use crate::nix::cleanup::tests::home;
    use crate::nix::generations::tests as other;
    use crate::util::process::which;

    #[test]
    fn only_versions_still_free_are_deleted() {
        let case = other::Case::new();
        let mut item = Item::new(What::Versions, "", "", "");
        item.versions = vec![1, 3, 77];
        let ran = RefCell::new(Vec::new());
        let run = |_: &Job, script: &str, words: &[String]| {
            ran.borrow_mut().push((script == REMOVE_GENERATIONS, words.to_vec()));
            Ok(true)
        };
        let place = case.place("v3", "v10");
        clean_with(&item, &Job::new(0), &place, &run).unwrap();
        item.versions = vec![3, 10];
        assert!(clean_with(&item, &Job::new(0), &place, &run).is_err());
        assert_eq!(*ran.borrow(), [(true, vec!["1".to_owned()])]);
    }

    /// Clean the store with a stand-in for nix-store and without root.
    fn run_as_user(tool: &str, stop: bool) -> (Job, Result<bool, String>) {
        let tools = tempfile::tempdir().unwrap();
        let bash = which("bash").unwrap();
        fs::write(tools.path().join("nix-store"), format!("#!{}\n{tool}\n", bash.display())).unwrap();
        fs::set_permissions(tools.path().join("nix-store"), fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&bash, tools.path().join("bash")).unwrap();
        let (env, job) = (which("env").unwrap(), Job::new(3));
        let result = std::thread::scope(|scope| {
            if stop {
                scope.spawn(|| {
                    std::thread::sleep(Duration::from_millis(300));
                    job.stop();
                });
            }
            run_script(&job, &[&env.to_string_lossy()], &tools.path().to_string_lossy(), COLLECT, &[])
        });
        (job, result)
    }

    #[test]
    fn progress() {
        let (job, result) = run_as_user("echo 'finding garbage collector roots...' >&2; echo \"deleting '/nix/store/a'\" >&2; echo \"deleting '/nix/store/b'\" >&2", false);
        assert_eq!((job.deleted(), job.phase(), result), (2, Phase::Deleting, Ok(true)));
    }

    #[test]
    fn stopping() {
        let start = Instant::now();
        let (job, result) = run_as_user("echo \"deleting '/nix/store/a'\" >&2; exec sleep 20", true);
        assert!(start.elapsed() < Duration::from_secs(5));
        assert_eq!((job.deleted(), result), (1, Ok(true)));
    }

    #[test]
    fn the_password_step() {
        // A closed prompt is a no; anything else that fails is said aloud.
        assert_eq!(run_as_user("exit 126", false).1, Ok(false));
        for code in [127, 1] {
            assert!(run_as_user(&format!("echo must be setuid root >&2; exit {code}"), false).1.unwrap_err().contains("setuid"));
        }
        assert_eq!(PKEXEC, "/run/wrappers/bin/pkexec");
    }
}
