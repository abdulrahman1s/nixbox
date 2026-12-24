//! A compositor without a screen, for one app.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

use serde_json::Value;

use super::group::Group;
use super::{SESSION, stopped};
use crate::utils::{Result, files, json as js, process};

/// What a program has to know to find the compositor.
const NAMES: [&str; 3] = ["WAYLAND_DISPLAY", "DISPLAY", "SWAYSOCK"];

pub struct Compositor {
    pub session: BTreeMap<String, String>,
    _sway: Group,
}

impl Compositor {
    /// The end of its log when it does not start.
    pub fn start(runtime: &Path) -> Result<Result<Self, String>> {
        let (config, session) = (runtime.join("sway.conf"), runtime.join("session.json"));
        let log = runtime.join("sway.log");
        let own = std::env::current_exe()?;
        fs::write(
            &config,
            format!(
                "xwayland enable\nexec '{}' {SESSION} '{}'\n",
                own.display(),
                session.display()
            ),
        )?;

        let mut sway = Group::spawn(
            logged(Command::new("sway"), &log)?
                .args(["--unsupported-gpu", "--config"])
                .arg(&config),
        )?;
        sway.wait(Duration::from_secs(10), || session.exists() || stopped());
        if !session.exists() {
            return Ok(Err(read_log(&log)));
        }
        Ok(Ok(Self {
            session: serde_json::from_str(&files::read_file(&session)?).unwrap_or_default(),
            _sway: sway,
        }))
    }

    pub fn has_window(&self) -> bool {
        let answer = process::run(
            Command::new("swaymsg")
                .args(["-t", "get_tree"])
                .envs(&self.session),
        );
        answer.is_ok_and(|answer| {
            answer.success()
                && serde_json::from_str(&answer.out).is_ok_and(|tree: Value| holds_window(&tree))
        })
    }
}

/// Called by the compositor. Nobody reads a file that is still being written.
pub fn write_session(file: &Path) -> Result<()> {
    let known: BTreeMap<&str, String> = NAMES
        .into_iter()
        .filter_map(|name| Some((name, std::env::var(name).ok()?)))
        .collect();
    let unfinished: PathBuf = file.with_extension("new");
    fs::write(&unfinished, js::to_line(&known))?;
    fs::rename(&unfinished, file)?;
    Ok(())
}

/// With everything it says in a file.
pub fn logged(mut command: Command, file: &Path) -> Result<Command> {
    let log = File::create(file)?;
    command
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    Ok(command)
}

pub fn read_log(file: &Path) -> String {
    // What was said last can take a moment to arrive.
    sleep(Duration::from_millis(50));
    fs::read(file).map(process::lossy).unwrap_or_default()
}

/// Only windows have a process in the tree.
fn holds_window(node: &Value) -> bool {
    let inner = ["nodes", "floating_nodes"]
        .into_iter()
        .filter_map(|name| node[name].as_array())
        .flatten();
    node["pid"].as_i64().is_some_and(|pid| pid != 0) || inner.into_iter().any(holds_window)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn windows_in_the_tree() {
        let window = json!({"name": "Hello", "pid": 12});
        let empty = json!({"nodes": [{"nodes": [], "floating_nodes": []}]});
        assert!(!holds_window(&empty));
        assert!(holds_window(&json!({"nodes": [{"nodes": [window]}]})));
        assert!(holds_window(
            &json!({"nodes": [{"nodes": [], "floating_nodes": [window]}]})
        ));
    }
}
