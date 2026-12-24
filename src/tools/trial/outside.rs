//! The private session, and what is left of it.

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

use super::compositor::{logged, read_log};
use super::group::Group;
use super::{INSIDE, Report, WAIT, stopped};
use crate::config::paths;
use crate::utils::{Result, last_chars, process};

/// A folder that is gone in the end.
struct Folder(PathBuf);

impl Folder {
    fn new(prefix: &str, base: &Path) -> Result<Self> {
        let folder = tempfile::Builder::new()
            .prefix(prefix)
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(base)?;
        Ok(Self(folder.keep()))
    }
}

impl Drop for Folder {
    /// The last programs of the session may still be writing.
    fn drop(&mut self) {
        for _ in 0..10 {
            if fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                return;
            }
            sleep(Duration::from_millis(200));
        }
        log::warn!("{} could not be deleted", self.0.display());
    }
}

pub fn try_app(program: &Path) -> Result<Report> {
    // The paths of sockets must stay short, so not in the usual temporary folder.
    let runtime = Folder::new("try-", &paths::runtime_path())?;
    let home = Folder::new("try-app-home-", &std::env::temp_dir())?;
    let report = runtime.0.join("report.json");
    let log = runtime.0.join("session.log");

    let mut session = Group::spawn(
        logged(Command::new("dbus-run-session"), &log)?
            .arg("--")
            .arg(std::env::current_exe()?)
            .arg(INSIDE)
            .arg(program)
            .arg(&report)
            .env_clear()
            .envs(environment(&runtime.0, &home.0)),
    )?;
    session.wait(WAIT + Duration::from_secs(30), stopped);
    // It stops the app first, which may take five seconds.
    session.stop(Duration::from_secs(8));

    let found = fs::read_to_string(&report)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    // The mount of the document portal would keep the folder.
    let _ = process::run(
        Command::new("fusermount3")
            .arg("-uz")
            .arg(runtime.0.join("doc")),
    );
    Ok(found.unwrap_or_else(|| Report {
        log: last_chars(&read_log(&log), 2000).into(),
        ..Report::default()
    }))
}

fn environment(runtime: &Path, home: &Path) -> Vec<(&'static str, String)> {
    let given = |name: &str| std::env::var(name).unwrap_or_default();
    let data = "/run/current-system/sw/share";
    vec![
        ("HOME", home.display().to_string()),
        ("XDG_RUNTIME_DIR", runtime.display().to_string()),
        ("PATH", given("PATH")),
        ("USER", given("USER")),
        ("LOGNAME", given("USER")),
        ("LANG", "C.UTF-8".into()),
        (
            "XDG_DATA_DIRS",
            format!("{}:{data}", given("TRY_DATA_DIRS")),
        ),
        ("XDG_CURRENT_DESKTOP", "sway".into()),
        ("WLR_BACKENDS", "headless".into()),
        ("WLR_LIBINPUT_NO_DEVICES", "1".into()),
        (
            "LOCALE_ARCHIVE",
            "/run/current-system/sw/lib/locale/locale-archive".into(),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_private_and_go() {
        let folder = Folder::new("nixbox-test-", &std::env::temp_dir()).unwrap();
        let path = folder.0.clone();
        fs::write(path.join("file"), "").unwrap();
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        drop(folder);
        assert!(!path.exists());
    }
}
